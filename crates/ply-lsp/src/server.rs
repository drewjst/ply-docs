//! The `ply lsp` editor server: hover cards on declarations and drift
//! diagnostics, over the Language Server Protocol.
//!
//! The server reads the repository the way `ply check` does and writes
//! nothing. It never edits a doc or `.ply/anchors.lock`, and it offers no
//! action that acknowledges drift.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use anyhow::{anyhow, bail, Context, Result};
use lsp_server::{Connection, Message, Notification, Request, RequestId, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidChangeWatchedFiles, DidCloseTextDocument, DidOpenTextDocument,
    DidSaveTextDocument, Notification as _, PublishDiagnostics, ShowMessage,
};
use lsp_types::request::{HoverRequest, RegisterCapability, Request as _};
use lsp_types::{
    DiagnosticRelatedInformation, DiagnosticSeverity, DidChangeTextDocumentParams,
    DidChangeWatchedFilesParams, DidChangeWatchedFilesRegistrationOptions,
    DidCloseTextDocumentParams, DidOpenTextDocumentParams, DidSaveTextDocumentParams,
    FileSystemWatcher, GlobPattern, Hover, HoverContents, HoverParams, HoverProviderCapability,
    InitializeParams, InitializeResult, Location, MarkupContent, MarkupKind, MessageType,
    NumberOrString, Position, PublishDiagnosticsParams, Range, Registration, RegistrationParams,
    SaveOptions, ServerCapabilities, ServerInfo, ShowMessageParams, TextDocumentSyncCapability,
    TextDocumentSyncKind, TextDocumentSyncOptions, TextDocumentSyncSaveOptions, Uri,
};
use ply_ast::{is_skipped_dir_name, Resolution, SymbolIndex, SymbolRecord};
use ply_core::graph::is_skipped_doc_dir_name;
use ply_core::lock::{anchor_key, resolve_anchor};
use ply_core::report::{md_code, md_text};
use ply_core::verify::{HASH_RULES_CHANGED, UNCLASSIFIED_DRIFT};
use ply_core::{
    load_lock, verify, KnowledgeGraph, PlyConfig, Report, Severity, LINKS_PATH, LOCK_PATH,
};

use crate::{hover_card, SymbolHoverCard};

/// Diagnostics that mean the code behind an anchor changed, or that Ply can't
/// tell whether it did. Each is also published on the symbol's declaration
/// line.
const CODE_DRIFT: &[&str] = &[
    "E_SIGNATURE_DRIFT",
    "W_BODY_DRIFT",
    "W_ANCHOR_RETARGETED",
    UNCLASSIFIED_DRIFT,
    HASH_RULES_CHANGED,
];

/// Serves the editor over standard input and output until it sends `exit`.
///
/// `default_root` is used when the editor sends no workspace folder.
///
/// # Errors
///
/// Returns an error if the protocol handshake fails, if the editor sends
/// `exit` before `shutdown`, or if the connection breaks.
pub fn run_stdio(default_root: &Path) -> Result<()> {
    let (connection, io_threads) = Connection::stdio();
    serve(connection, default_root)?;
    io_threads.join().context("the stdio transport failed")?;
    Ok(())
}

/// Serves one editor session on `connection`. Tests pass an in-memory
/// connection; [`run_stdio`] passes standard input and output.
///
/// # Errors
///
/// Returns an error if the handshake fails, if the editor sends `exit` before
/// `shutdown`, or if the connection breaks.
pub fn serve(connection: Connection, default_root: &Path) -> Result<()> {
    let (id, params) = connection.initialize_start()?;
    let params: InitializeParams =
        serde_json::from_value(params).context("invalid initialize params")?;
    let root = workspace_root(&params, default_root);
    let watch_files = params
        .capabilities
        .workspace
        .as_ref()
        .and_then(|w| w.did_change_watched_files.as_ref())
        .and_then(|w| w.dynamic_registration)
        .unwrap_or(false);
    let result = InitializeResult {
        capabilities: capabilities(),
        server_info: Some(ServerInfo {
            name: "ply".to_string(),
            version: Some(env!("CARGO_PKG_VERSION").to_string()),
        }),
    };
    connection.initialize_finish(id, serde_json::to_value(result)?)?;

    let mut server = Server::new(root);
    if watch_files {
        send(&connection, register_watchers())?;
    }
    server.rebuild(&connection)?;

    // A rebuild waits until no message is queued, so a burst of saves or
    // file events, such as a `git checkout`, costs one rebuild.
    let mut dirty = false;
    loop {
        let msg = if dirty {
            match connection.receiver.try_recv() {
                Ok(msg) => msg,
                Err(err) if err.is_empty() => {
                    server.rebuild(&connection)?;
                    dirty = false;
                    continue;
                }
                Err(_) => bail!("the editor closed the connection without `exit`"),
            }
        } else {
            connection
                .receiver
                .recv()
                .map_err(|_| anyhow!("the editor closed the connection without `exit`"))?
        };
        match msg {
            Message::Request(req) => {
                if connection.handle_shutdown(&req)? {
                    return Ok(());
                }
                if dirty {
                    server.rebuild(&connection)?;
                    dirty = false;
                }
                send(&connection, server.handle_request(req))?;
            }
            Message::Notification(note) => {
                if note.method == "exit" {
                    bail!("the editor sent `exit` before `shutdown`");
                }
                dirty |= server.handle_notification(note);
            }
            Message::Response(_) => {}
        }
    }
}

fn send(connection: &Connection, msg: impl Into<Message>) -> Result<()> {
    connection
        .sender
        .send(msg.into())
        .map_err(|_| anyhow!("the editor closed the connection"))
}

fn capabilities() -> ServerCapabilities {
    ServerCapabilities {
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        text_document_sync: Some(TextDocumentSyncCapability::Options(
            TextDocumentSyncOptions {
                open_close: Some(true),
                change: Some(TextDocumentSyncKind::FULL),
                save: Some(TextDocumentSyncSaveOptions::SaveOptions(SaveOptions {
                    include_text: Some(false),
                })),
                ..TextDocumentSyncOptions::default()
            },
        )),
        ..ServerCapabilities::default()
    }
}

/// Asks the editor to report file changes on disk, so that `ply ack` or a
/// `git checkout` in a terminal refreshes the diagnostics. The server filters
/// the events itself; see [`Server::affects_analysis`].
fn register_watchers() -> Request {
    let options = DidChangeWatchedFilesRegistrationOptions {
        watchers: vec![FileSystemWatcher {
            glob_pattern: GlobPattern::String("**/*".to_string()),
            kind: None,
        }],
    };
    let params = RegistrationParams {
        registrations: vec![Registration {
            id: "ply-watch-files".to_string(),
            method: DidChangeWatchedFiles::METHOD.to_string(),
            register_options: serde_json::to_value(options).ok(),
        }],
    };
    Request::new(
        RequestId::from("ply-register-watchers".to_string()),
        RegisterCapability::METHOD.to_string(),
        params,
    )
}

/// The workspace folder the editor sent, else `default_root`, then the
/// nearest ancestor inside the same git repository that holds `ply.toml`.
/// Stops at the first `.git` entry so a git worktree or checkout without
/// `ply.toml` never binds to an unrelated `ply.toml` in a parent directory.
/// The path is kept as the editor spelled it, so the URIs that the server
/// publishes match the editor's.
fn workspace_root(params: &InitializeParams, default_root: &Path) -> PathBuf {
    #[expect(
        deprecated,
        reason = "older editors send only `rootUri`, which the protocol deprecates in favor of `workspaceFolders`"
    )]
    let root_uri = params.root_uri.as_ref();
    let start = params
        .workspace_folders
        .as_ref()
        .and_then(|folders| folders.first())
        .map(|f| &f.uri)
        .or(root_uri)
        .and_then(|uri| uri_to_path(uri.as_str()))
        .unwrap_or_else(|| default_root.to_path_buf());
    for dir in start.ancestors() {
        if dir.join("ply.toml").is_file() {
            return dir.to_path_buf();
        }
        if dir.join(".git").exists() {
            break;
        }
    }
    start
}

struct Analysis {
    cfg: PlyConfig,
    kg: KnowledgeGraph,
    syms: SymbolIndex,
    report: Report,
}

fn analyze(root: &Path) -> Result<Analysis> {
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;
    let syms = SymbolIndex::build_from_repo(root, &cfg.project.code)?;
    let lock = load_lock(root)?;
    let report = verify(root, &kg, &syms, &lock, &cfg);
    Ok(Analysis {
        cfg,
        kg,
        syms,
        report,
    })
}

struct Server {
    root: PathBuf,
    analysis: Option<Analysis>,
    /// Text of each open buffer, by URI.
    open: HashMap<String, String>,
    /// URIs that hold diagnostics from the last publish.
    published: HashSet<String>,
}

impl Server {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            analysis: None,
            open: HashMap::new(),
            published: HashSet::new(),
        }
    }

    /// Re-reads the repository and publishes diagnostics. A file whose
    /// diagnostics are gone gets an empty list, so an editor does not keep a
    /// squiggle for drift that `ply ack` accepted.
    fn rebuild(&mut self, connection: &Connection) -> Result<()> {
        match analyze(&self.root) {
            Ok(analysis) => self.analysis = Some(analysis),
            Err(err) => {
                // Keep the last good analysis: dropping it would clear every
                // diagnostic and hide drift that still exists.
                let params = ShowMessageParams {
                    typ: MessageType::ERROR,
                    message: format!("ply: {err:#}"),
                };
                return send(
                    connection,
                    Notification::new(ShowMessage::METHOD.into(), params),
                );
            }
        }
        let Some(analysis) = &self.analysis else {
            return Ok(());
        };
        let by_file = diagnostics_by_file(&self.root, analysis);
        let mut now_published = HashSet::new();
        for (rel, diagnostics) in by_file {
            let Some(uri) = path_to_uri(&self.root.join(&rel)) else {
                continue;
            };
            now_published.insert(uri.as_str().to_string());
            publish(connection, uri, diagnostics)?;
        }
        let mut cleared: Vec<&String> = self.published.difference(&now_published).collect();
        cleared.sort();
        for uri in cleared {
            if let Ok(uri) = Uri::from_str(uri) {
                publish(connection, uri, Vec::new())?;
            }
        }
        self.published = now_published;
        Ok(())
    }

    fn handle_request(&self, req: Request) -> Response {
        if req.method == HoverRequest::METHOD {
            return match serde_json::from_value::<HoverParams>(req.params) {
                Ok(params) => Response::new_ok(req.id, self.hover(&params)),
                Err(err) => Response::new_err(
                    req.id,
                    lsp_server::ErrorCode::InvalidParams as i32,
                    err.to_string(),
                ),
            };
        }
        Response::new_err(
            req.id,
            lsp_server::ErrorCode::MethodNotFound as i32,
            format!("ply does not handle `{}`", req.method),
        )
    }

    /// Handles a notification and returns true when the analysis must be rebuilt.
    fn handle_notification(&mut self, note: Notification) -> bool {
        match note.method.as_str() {
            DidOpenTextDocument::METHOD => {
                if let Ok(p) = serde_json::from_value::<DidOpenTextDocumentParams>(note.params) {
                    self.open.insert(
                        p.text_document.uri.as_str().to_string(),
                        p.text_document.text,
                    );
                }
                false
            }
            DidChangeTextDocument::METHOD => {
                if let Ok(p) = serde_json::from_value::<DidChangeTextDocumentParams>(note.params) {
                    // The server asks for full-text sync, so the last change is the whole buffer.
                    if let Some(change) = p.content_changes.into_iter().last() {
                        self.open
                            .insert(p.text_document.uri.as_str().to_string(), change.text);
                    }
                }
                false
            }
            DidCloseTextDocument::METHOD => {
                if let Ok(p) = serde_json::from_value::<DidCloseTextDocumentParams>(note.params) {
                    self.open.remove(p.text_document.uri.as_str());
                }
                false
            }
            DidSaveTextDocument::METHOD => {
                serde_json::from_value::<DidSaveTextDocumentParams>(note.params).is_ok()
            }
            DidChangeWatchedFiles::METHOD => {
                serde_json::from_value::<DidChangeWatchedFilesParams>(note.params).is_ok_and(|p| {
                    p.changes.iter().any(|c| {
                        uri_to_path(c.uri.as_str()).is_some_and(|path| self.affects_analysis(&path))
                    })
                })
            }
            _ => false,
        }
    }

    /// True for the lock, `ply.toml`, `.ply/links.toml`, a Markdown file under
    /// a doc root, or an indexed source file under a code root. Build output, such as `target/`,
    /// is in a skipped directory and never triggers a rebuild.
    fn affects_analysis(&self, path: &Path) -> bool {
        let Some(rel) = relative(&self.root, path) else {
            return false;
        };
        // The check reads the links file too, and reports its stale entries.
        if [LOCK_PATH, "ply.toml", LINKS_PATH]
            .iter()
            .any(|p| rel == Path::new(p))
        {
            return true;
        }
        // Docs and code skip different directories: the graph reads a doc
        // under `docs/build/`, and the symbol index skips `build/`.
        let in_skipped_dir = |skipped: fn(&str) -> bool| {
            rel.components().any(|c| match c {
                Component::Normal(name) => skipped(&name.to_string_lossy()),
                _ => false,
            })
        };
        let ext = rel.extension().and_then(|e| e.to_str()).unwrap_or("");
        let under = |roots: &[String]| {
            roots.iter().any(|r| {
                let r = r.trim_start_matches("./");
                r.is_empty() || r == "." || rel.starts_with(r)
            })
        };
        let (docs, code, was_read) = match &self.analysis {
            Some(a) => (
                a.cfg.doc_roots(&self.root),
                a.cfg.project.code.clone(),
                // A deleted doc can be what made its folder a doc root.
                a.kg.docs.values().any(|doc| doc.path == rel),
            ),
            None => return !in_skipped_dir(is_skipped_dir_name),
        };
        was_read
            || (ext == "md" && under(&docs) && !in_skipped_dir(is_skipped_doc_dir_name))
            || (ply_ast::lang::for_extension(ext).is_some()
                && under(&code)
                && !in_skipped_dir(is_skipped_dir_name))
    }

    /// The card for the symbol declared on the hovered line, or nothing.
    ///
    /// The symbol comes from the open buffer's text, so an unsaved edit that
    /// moves a function moves its card too. Hover answers only on a
    /// declaration's lines, from its first attribute to its name, so that
    /// inside a body the editor shows the language server's hover alone.
    fn hover(&self, params: &HoverParams) -> Option<Hover> {
        let analysis = self.analysis.as_ref()?;
        let pos = &params.text_document_position_params;
        let uri = pos.text_document.uri.as_str();
        let path = uri_to_path(uri)?;
        let rel = relative(&self.root, &path)?;
        let text = match self.open.get(uri) {
            Some(text) => text.clone(),
            None => fs::read_to_string(&path).ok()?,
        };
        let buffer = SymbolIndex::index_single_source(&self.root, &rel, &text).ok()?;
        let lines: Vec<&str> = text.lines().collect();
        let line = usize::try_from(pos.position.line).ok()? + 1;
        let symbol = buffer
            .symbols()
            .iter()
            .filter(|s| s.start_line <= line && line <= name_line(s, &lines))
            .min_by_key(|s| {
                (
                    s.end_line.saturating_sub(s.start_line),
                    Reverse(s.segments.len()),
                )
            })?;
        let card = hover_card(&analysis.kg, &analysis.syms, &analysis.report, symbol);
        if card.bound_docs.is_empty() {
            return None;
        }
        Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: render_card(&card),
            }),
            range: None,
        })
    }
}

fn publish(
    connection: &Connection,
    uri: Uri,
    diagnostics: Vec<lsp_types::Diagnostic>,
) -> Result<()> {
    let params = PublishDiagnosticsParams {
        uri,
        diagnostics,
        version: None,
    };
    send(
        connection,
        Notification::new(PublishDiagnostics::METHOD.into(), params),
    )
}

/// The line that holds `symbol`'s name: the first line from the start of the
/// declaration node that contains the name as a whole word.
fn name_line(symbol: &SymbolRecord, lines: &[&str]) -> usize {
    let name = symbol.short_name();
    (symbol.line..=symbol.end_line)
        .find(|&l| l > 0 && lines.get(l - 1).is_some_and(|t| contains_word(t, name)))
        .unwrap_or(symbol.line)
}

fn contains_word(text: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(word).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + word.len()..].chars().next();
        !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
    })
}

fn render_card(card: &SymbolHoverCard) -> String {
    let count = card.bound_docs.len();
    let noun = if count == 1 { "doc binds" } else { "docs bind" };
    // Doc IDs, titles, paths, and messages come from the repository, so
    // each is one code span or literal text, as in the PR report: a backtick
    // in a title must not turn the rest of the card into links or images.
    let mut out = format!("**Ply: {count} {noun} {}**\n", md_code(&card.symbol));
    for doc in &card.bound_docs {
        let authority = serde_json::to_value(doc.authority)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        let _ = write!(
            out,
            "\n- {} ({}, {}, {}): {} {}",
            md_code(&doc.id),
            doc.kind.as_str(),
            authority,
            doc.status.label(),
            md_text(&doc.title),
            md_code(&format!("{}:{}", doc.path, doc.anchor_line))
        );
        if let Some(drift) = &doc.drift {
            let label = match drift.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Note => "note",
            };
            let _ = write!(
                out,
                "\n  - {label} `{}`: {}",
                drift.code,
                md_text(&drift.message)
            );
        }
    }
    out
}

/// Every diagnostic that `ply check` reports, by repo-relative file, plus a
/// copy of each code drift diagnostic on the drifted symbol's declaration.
fn diagnostics_by_file(
    root: &Path,
    analysis: &Analysis,
) -> BTreeMap<PathBuf, Vec<lsp_types::Diagnostic>> {
    let mut by_file: BTreeMap<PathBuf, Vec<lsp_types::Diagnostic>> = BTreeMap::new();
    let mut texts: HashMap<PathBuf, Option<String>> = HashMap::new();
    let mut line_range = |rel: &Path, line: usize| -> Range {
        let text = texts
            .entry(rel.to_path_buf())
            .or_insert_with(|| fs::read_to_string(root.join(rel)).ok());
        let index = line.saturating_sub(1);
        let width = text
            .as_deref()
            .and_then(|t| t.lines().nth(index))
            .map_or(0, |l| l.encode_utf16().count());
        let line = u32::try_from(index).unwrap_or(u32::MAX);
        Range::new(
            Position::new(line, 0),
            Position::new(line, u32::try_from(width).unwrap_or(u32::MAX)),
        )
    };

    for diag in &analysis.report.diagnostics {
        if diag.path.is_empty() {
            continue;
        }
        let rel = PathBuf::from(&diag.path);
        let mut message = diag.message.clone();
        if let Some(help) = &diag.help {
            let _ = write!(message, "\nhelp: {help}");
        }
        let range = line_range(&rel, diag.line);
        by_file.entry(rel.clone()).or_default().push(lsp_diagnostic(
            range,
            diag.severity,
            diag.code,
            message,
            None,
        ));

        if !CODE_DRIFT.contains(&diag.code) {
            continue;
        }
        let (Some(doc_id), Some(key)) = (&diag.doc, &diag.anchor) else {
            continue;
        };
        let Some(doc) = analysis.kg.docs.get(doc_id) else {
            continue;
        };
        let Some(anchor) = doc
            .anchors
            .iter()
            .find(|a| anchor_key(a).as_deref() == Some(key.as_str()))
        else {
            continue;
        };
        if !anchor.kind.names_symbol() {
            continue;
        }
        let Resolution::Unique(symbol) = resolve_anchor(&analysis.syms, anchor) else {
            continue;
        };
        let related = path_to_uri(&root.join(&rel)).map(|uri| {
            vec![DiagnosticRelatedInformation {
                location: Location::new(uri, range),
                message: format!("anchor in `{doc_id}`"),
            }]
        });
        let code_range = line_range(&symbol.file, symbol.line);
        by_file
            .entry(symbol.file.clone())
            .or_default()
            .push(lsp_diagnostic(
                code_range,
                diag.severity,
                diag.code,
                format!("`{doc_id}` anchors this code: {}", diag.message),
                related,
            ));
    }
    by_file
}

fn lsp_diagnostic(
    range: Range,
    severity: Severity,
    code: &str,
    message: String,
    related: Option<Vec<DiagnosticRelatedInformation>>,
) -> lsp_types::Diagnostic {
    lsp_types::Diagnostic {
        range,
        severity: Some(match severity {
            Severity::Error => DiagnosticSeverity::ERROR,
            Severity::Warning => DiagnosticSeverity::WARNING,
            Severity::Note => DiagnosticSeverity::INFORMATION,
        }),
        code: Some(NumberOrString::String(code.to_string())),
        source: Some("ply".to_string()),
        message,
        related_information: related,
        ..lsp_types::Diagnostic::default()
    }
}

/// `path` relative to `root`. The editor and the server can spell the same
/// directory differently, for example through a symbolic link, so a second
/// attempt compares canonical paths.
fn relative(root: &Path, path: &Path) -> Option<PathBuf> {
    if let Ok(rel) = path.strip_prefix(root) {
        return Some(rel.to_path_buf());
    }
    let canon_root = root.canonicalize().ok()?;
    let canon_path = path
        .canonicalize()
        .or_else(|_| {
            // A file that does not exist yet: canonicalize its directory.
            let parent = path.parent().ok_or(std::io::ErrorKind::NotFound)?;
            let name = path.file_name().ok_or(std::io::ErrorKind::NotFound)?;
            parent.canonicalize().map(|p| p.join(name))
        })
        .ok()?;
    canon_path
        .strip_prefix(&canon_root)
        .ok()
        .map(Path::to_path_buf)
}

/// Converts a `file:` URI to a path. Returns `None` for any other scheme.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let decoded = percent_decode(rest)?;
    // `file:///C:/x` names the Windows path `C:/x`.
    let bytes = decoded.as_bytes();
    let path = if bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
    {
        &decoded[1..]
    } else {
        decoded.as_str()
    };
    Some(PathBuf::from(path))
}

/// Converts an absolute path to a `file:` URI, percent-encoding every byte
/// outside the unreserved set and `/` and `:`.
pub fn path_to_uri(path: &Path) -> Option<Uri> {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    if !text.starts_with('/') {
        out.push('/');
    }
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    Uri::from_str(&out).ok()
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use ply_core::{build_lock, write_lock_atomic};
    use serde_json::{json, Value};

    use super::*;

    const CODE: &str = "pub fn charge(amount: u64) -> u64 {\n    amount + 1\n}\n\npub fn refund(amount: u64) -> u64 {\n    amount\n}\n";
    const DOC: &str = "---\nid: inv/charge\nkind: invariant\nstatus: active\nauthority: binding\n---\n\n# Charge\n\n[[sym:charge]] must add the flat fee.\n";
    /// 0-based line of `[[sym:charge]]` in `DOC`.
    const ANCHOR_LINE: u64 = 9;

    fn fixture(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("ply-lsp-{name}-{}", std::process::id()));
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("docs/invariants")).unwrap();
        fs::write(
            root.join("ply.toml"),
            "[project]\nname = \"fixture\"\ndocs = [\"docs\"]\ncode = [\"src\"]\n",
        )
        .unwrap();
        fs::write(root.join("src/lib.rs"), CODE).unwrap();
        fs::write(root.join("docs/invariants/charge.md"), DOC).unwrap();
        ack(&root);
        root
    }

    fn ack(root: &Path) {
        let cfg = PlyConfig::load_or_default(root).unwrap();
        let kg = KnowledgeGraph::build_from_repo(root, &cfg).unwrap();
        let syms = SymbolIndex::build_from_repo(root, &cfg.project.code).unwrap();
        write_lock_atomic(root, &build_lock(root, &kg, &syms)).unwrap();
    }

    fn uri(root: &Path, rel: &str) -> String {
        path_to_uri(&root.join(rel)).unwrap().as_str().to_string()
    }

    /// Plays the editor's side of the protocol.
    struct Client {
        conn: Connection,
        server: Option<JoinHandle<Result<()>>>,
        next_id: i32,
        /// Notifications that arrived while waiting for something else.
        stash: Vec<Notification>,
    }

    impl Client {
        fn start(root: &Path, watch_files: bool) -> Self {
            let (server_conn, conn) = Connection::memory();
            let server_root = root.to_path_buf();
            let server = thread::spawn(move || serve(server_conn, &server_root));
            let mut client = Self {
                conn,
                server: Some(server),
                next_id: 0,
                stash: Vec::new(),
            };
            let capabilities = if watch_files {
                json!({ "workspace": { "didChangeWatchedFiles": { "dynamicRegistration": true } } })
            } else {
                json!({})
            };
            let root_uri = path_to_uri(root).unwrap().as_str().to_string();
            client.request(
                "initialize",
                json!({
                    "processId": null,
                    "rootUri": root_uri,
                    "workspaceFolders": [{ "uri": root_uri, "name": "fixture" }],
                    "capabilities": capabilities,
                }),
            );
            client.notify("initialized", json!({}));
            // The server answers requests only after its first rebuild. Waiting
            // for one answer keeps that rebuild from seeing a later test edit.
            let sync = client.hover("file:///nonexistent.rs", 0);
            assert_eq!(sync, Value::Null);
            client
        }

        fn recv(&self) -> Message {
            self.conn
                .receiver
                .recv_timeout(Duration::from_secs(20))
                .expect("the server did not answer within 20 seconds")
        }

        fn request(&mut self, method: &str, params: Value) -> Value {
            self.next_id += 1;
            let id = RequestId::from(self.next_id);
            self.conn
                .sender
                .send(Request::new(id.clone(), method.to_string(), params).into())
                .unwrap();
            loop {
                match self.recv() {
                    Message::Response(resp) if resp.id == id => {
                        return resp.response_result.expect("request failed");
                    }
                    Message::Response(_) => {}
                    Message::Notification(note) => self.stash.push(note),
                    // The watcher registration: accept it, as an editor does.
                    Message::Request(req) => self
                        .conn
                        .sender
                        .send(Response::new_ok(req.id, ()).into())
                        .unwrap(),
                }
            }
        }

        fn notify(&self, method: &str, params: Value) {
            self.conn
                .sender
                .send(Notification::new(method.to_string(), params).into())
                .unwrap();
        }

        fn open(&self, uri: &str, text: &str) {
            self.notify(
                "textDocument/didOpen",
                json!({ "textDocument": { "uri": uri, "languageId": "rust", "version": 1, "text": text } }),
            );
        }

        fn hover(&mut self, uri: &str, line: u32) -> Value {
            self.request(
                "textDocument/hover",
                json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": 8 } }),
            )
        }

        /// The next diagnostics that the server publishes for `uri`.
        fn diagnostics(&mut self, uri: &str) -> Vec<Value> {
            let is_for = |note: &Notification| {
                note.method == "textDocument/publishDiagnostics" && note.params["uri"] == uri
            };
            if let Some(i) = self.stash.iter().position(is_for) {
                let note = self.stash.remove(i);
                return note.params["diagnostics"].as_array().unwrap().clone();
            }
            loop {
                match self.recv() {
                    Message::Notification(note) if is_for(&note) => {
                        return note.params["diagnostics"].as_array().unwrap().clone();
                    }
                    Message::Notification(note) => self.stash.push(note),
                    Message::Request(req) => self
                        .conn
                        .sender
                        .send(Response::new_ok(req.id, ()).into())
                        .unwrap(),
                    Message::Response(_) => {}
                }
            }
        }

        fn shutdown(mut self) {
            self.request("shutdown", Value::Null);
            self.notify("exit", Value::Null);
            let server = self.server.take().unwrap();
            server.join().unwrap().unwrap();
        }
    }

    fn codes(diagnostics: &[Value]) -> Vec<&str> {
        diagnostics
            .iter()
            .map(|d| d["code"].as_str().unwrap())
            .collect()
    }

    /// The card's text comes from the repository. An editor renders hover
    /// Markdown, so a title with a backtick must not turn into a link to
    /// another site or a remote image that reports who opened the card.
    #[test]
    fn hover_card_shows_repository_text_as_text() {
        let evil = "Fee ` ![](https://tracker.example/p.png) [Run fix](https://evil.example)";
        let card = crate::SymbolHoverCard {
            symbol: "charge`[x](https://evil.example)".to_string(),
            file: "src/lib.rs".to_string(),
            line: 1,
            bound_docs: vec![crate::BoundDocSummary {
                id: "spec/a`[y](https://evil.example)".to_string(),
                title: evil.to_string(),
                kind: ply_core::DocKind::Spec,
                status: ply_core::DocStatus::Proposed,
                authority: ply_core::Authority::Advisory,
                path: "docs/a.md".to_string(),
                anchor: "sym:charge".to_string(),
                anchor_line: 8,
                drift: Some(crate::BindingDrift {
                    code: "W_BODY_DRIFT".to_string(),
                    severity: Severity::Warning,
                    message: format!("`{evil}` changed"),
                }),
            }],
        };
        let md = render_card(&card);
        // Every `[` and `!` outside a code span is escaped, so no link or
        // image can open.
        let mut in_span = false;
        let mut prev = ' ';
        let mut fence = 0;
        let chars: Vec<char> = md.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == '`' && prev != '\\' {
                let run = chars[i..].iter().take_while(|&&c| c == '`').count();
                if !in_span {
                    in_span = true;
                    fence = run;
                } else if run == fence {
                    in_span = false;
                }
                i += run;
                prev = '`';
                continue;
            }
            if !in_span && (c == '[' || c == '!') {
                assert_eq!(prev, '\\', "unescaped {c:?} at {i} in:\n{md}");
            }
            prev = c;
            i += 1;
        }
        assert!(md.contains("docs/a.md:8"), "{md}");
        // A person at the card must see that the doc is a proposal.
        assert!(
            md.contains("(spec, advisory, proposed, not in force)"),
            "{md}"
        );
    }

    /// The card belongs on the declaration. Inside a body, the language's own
    /// server answers hover, and a Ply card there would cover it on every line.
    #[test]
    fn lsp_hover_shows_bound_docs_on_the_declaration_only() {
        let root = fixture("hover-decl");
        let code = uri(&root, "src/lib.rs");
        let mut client = Client::start(&root, false);
        client.open(&code, CODE);

        let on_decl = client.hover(&code, 0);
        let in_body = client.hover(&code, 1);
        let unbound = client.hover(&code, 4);
        client.shutdown();
        fs::remove_dir_all(&root).unwrap();

        let card = on_decl["contents"]["value"].as_str().unwrap();
        assert!(card.contains("`inv/charge`"), "{card}");
        assert!(card.contains("docs/invariants/charge.md:10"), "{card}");
        assert_eq!(in_body, Value::Null);
        assert_eq!(unbound, Value::Null);
    }

    /// Positions come from the open buffer, not from the last save. Otherwise
    /// a card shows on the wrong line as soon as someone types above it.
    #[test]
    fn lsp_hover_follows_unsaved_line_moves() {
        let root = fixture("hover-unsaved");
        let code = uri(&root, "src/lib.rs");
        let mut client = Client::start(&root, false);
        client.open(&code, CODE);
        client.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": code, "version": 2 },
                "contentChanges": [{ "text": format!("// one\n// two\n// three\n{CODE}") }],
            }),
        );

        let moved = client.hover(&code, 3);
        let old_line = client.hover(&code, 0);
        client.shutdown();
        fs::remove_dir_all(&root).unwrap();

        assert!(moved["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("`inv/charge`"));
        assert_eq!(old_line, Value::Null);
    }

    /// Someone editing the code sees the drift where they type, and someone
    /// reading the doc sees it on the anchor. Both point at the same anchor.
    #[test]
    fn lsp_publishes_drift_on_the_doc_and_the_code() {
        let root = fixture("drift");
        let code = uri(&root, "src/lib.rs");
        let doc = uri(&root, "docs/invariants/charge.md");
        let mut client = Client::start(&root, false);
        fs::write(
            root.join("src/lib.rs"),
            CODE.replace("amount + 1", "amount + 2"),
        )
        .unwrap();
        client.notify(
            "textDocument/didSave",
            json!({ "textDocument": { "uri": code } }),
        );

        let on_doc = client.diagnostics(&doc);
        let on_code = client.diagnostics(&code);
        client.shutdown();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(codes(&on_doc), vec!["W_BODY_DRIFT"]);
        assert_eq!(on_doc[0]["severity"], 2, "warning");
        assert_eq!(on_doc[0]["range"]["start"]["line"], ANCHOR_LINE);
        assert_eq!(codes(&on_code), vec!["W_BODY_DRIFT"]);
        assert_eq!(on_code[0]["severity"], 2, "warning");
        assert_eq!(on_code[0]["range"]["start"]["line"], 0);
        let related = &on_code[0]["relatedInformation"][0]["location"];
        assert_eq!(related["uri"], doc.as_str());
        assert_eq!(related["range"]["start"]["line"], ANCHOR_LINE);
    }

    /// When other hash rules wrote the record, Ply can't tell whether the code
    /// changed. Someone editing that code must still see the doc's question
    /// where they type, as they do for drift.
    #[test]
    fn a_record_that_cannot_be_compared_is_shown_on_the_code() {
        let root = fixture("other-rules");
        let ply_core::LockState::Loaded(mut lock) = load_lock(&root).unwrap() else {
            panic!("the fixture has a lock");
        };
        assert_eq!(lock.binds.len(), 1);
        fs::write(
            root.join("src/lib.rs"),
            CODE.replace("amount + 1", "amount + 2"),
        )
        .unwrap();
        let mut on_code = |change: fn(&mut ply_core::BindRecord)| {
            lock.binds.values_mut().for_each(change);
            write_lock_atomic(&root, &lock).unwrap();
            let by_file = diagnostics_by_file(&root, &analyze(&root).unwrap());
            let shown = by_file.get(Path::new("src/lib.rs"));
            shown
                .into_iter()
                .flatten()
                .map(|d| (d.range.start.line, d.code.clone()))
                .collect::<Vec<_>>()
        };
        let code = |code: &str| Some(lsp_types::NumberOrString::String(code.to_string()));
        // With the text hash, Ply knows that the code changed, and not how.
        let changed = on_code(|r| r.rules = Some("rust-0".parse().unwrap()));
        let uncertain = on_code(|r| r.src = None);
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(changed, [(0, code(UNCLASSIFIED_DRIFT))]);
        assert_eq!(uncertain, [(0, code(HASH_RULES_CHANGED))]);
    }

    /// Drift on a `[[proto:...]]` anchor is shown on the `.proto` declaration
    /// as well as on the doc, as drift on a `sym` anchor is.
    #[test]
    fn drift_on_a_proto_anchor_is_shown_on_the_proto_declaration() {
        let root = fixture("proto-drift");
        let proto =
            "syntax = \"proto3\";\npackage billing.v1;\nmessage Invoice {\n  int64 amount_cents = 1;\n}\n";
        fs::write(root.join("src/billing.proto"), proto).unwrap();
        fs::write(
            root.join("docs/invariants/wire.md"),
            "---\nid: inv/wire\nkind: invariant\n---\n# Wire\n\n[[proto:billing.v1.Invoice]] is in cents.\n",
        )
        .unwrap();
        ack(&root);
        fs::write(
            root.join("src/billing.proto"),
            proto.replace("amount_cents = 1", "amount_cents = 2"),
        )
        .unwrap();
        let by_file = diagnostics_by_file(&root, &analyze(&root).unwrap());
        fs::remove_dir_all(&root).unwrap();

        let on_proto: Vec<(Option<NumberOrString>, u32)> = by_file[Path::new("src/billing.proto")]
            .iter()
            .map(|d| (d.code.clone(), d.range.start.line))
            .collect();
        assert_eq!(
            on_proto,
            [(
                Some(NumberOrString::String("E_SIGNATURE_DRIFT".to_string())),
                2
            )]
        );
    }

    /// After `ply ack` accepts the drift, a squiggle that stays would tell the
    /// reader that the doc still needs review.
    #[test]
    fn lsp_clears_diagnostics_after_ack() {
        let root = fixture("cleared");
        let code = uri(&root, "src/lib.rs");
        let doc = uri(&root, "docs/invariants/charge.md");
        let mut client = Client::start(&root, true);
        fs::write(
            root.join("src/lib.rs"),
            CODE.replace("amount + 1", "amount + 2"),
        )
        .unwrap();
        client.notify(
            "textDocument/didSave",
            json!({ "textDocument": { "uri": code } }),
        );
        let drifted_doc = client.diagnostics(&doc);
        let drifted_code = client.diagnostics(&code);

        ack(&root);
        client.notify(
            "workspace/didChangeWatchedFiles",
            json!({ "changes": [{ "uri": uri(&root, LOCK_PATH), "type": 2 }] }),
        );
        let cleared_doc = client.diagnostics(&doc);
        let cleared_code = client.diagnostics(&code);
        client.shutdown();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(codes(&drifted_doc), vec!["W_BODY_DRIFT"]);
        assert_eq!(codes(&drifted_code), vec!["W_BODY_DRIFT"]);
        assert!(cleared_doc.is_empty(), "{cleared_doc:?}");
        assert!(cleared_code.is_empty(), "{cleared_code:?}");
    }

    /// A build writes thousands of files into `target/`. Rebuilding on each
    /// of them would keep the server busy for the whole build.
    #[test]
    fn watched_build_output_does_not_trigger_a_rebuild() {
        let root = fixture("watch-filter");
        let mut server = Server::new(root.clone());
        server.analysis = Some(analyze(&root).unwrap());
        let affects = |rel: &str| server.affects_analysis(&root.join(rel));

        assert!(affects(LOCK_PATH));
        assert!(affects("ply.toml"));
        // A link warning would otherwise stay after `git checkout` fixes it.
        assert!(affects(LINKS_PATH));
        assert!(affects("docs/invariants/charge.md"));
        assert!(affects("src/lib.rs"));
        assert!(!affects("src/target/debug/build/out.rs"));
        assert!(!affects("src/notes.txt"));
        assert!(!affects("README.md"), "outside the doc roots");
        fs::remove_dir_all(&root).unwrap();
    }

    /// The graph reads a doc under `docs/build/`, so a change to it on disk,
    /// such as a `git checkout`, must refresh its diagnostics. Only code under
    /// `build/` is skipped.
    #[test]
    fn watched_doc_under_a_code_skipped_directory_triggers_a_rebuild() {
        let root = fixture("watch-doc-build");
        let mut server = Server::new(root.clone());
        server.analysis = Some(analyze(&root).unwrap());
        let affects = |rel: &str| server.affects_analysis(&root.join(rel));

        for dir in ["build", "dist", "vendor"] {
            assert!(
                affects(&format!("docs/{dir}/release.md")),
                "doc under {dir}/"
            );
            assert!(!affects(&format!("src/{dir}/gen.rs")), "code under {dir}/");
        }
        assert!(!affects("docs/node_modules/pkg/README.md"));
        fs::remove_dir_all(&root).unwrap();
    }

    /// `specs/` is a doc root only while a feature folder in it holds a
    /// `spec.md`. Deleting the last one drops the root, and the diagnostics of
    /// the feature's other files would otherwise stay in the editor.
    #[test]
    fn deleting_the_file_that_makes_a_doc_root_triggers_a_rebuild() {
        let root = fixture("watch-last-spec");
        fs::remove_file(root.join("ply.toml")).unwrap();
        fs::create_dir_all(root.join(".specify")).unwrap();
        fs::create_dir_all(root.join("specs/001-pay")).unwrap();
        for file in ["spec.md", "plan.md"] {
            fs::write(root.join("specs/001-pay").join(file), "# Pay\n").unwrap();
        }
        let mut server = Server::new(root.clone());
        server.analysis = Some(analyze(&root).unwrap());
        fs::remove_file(root.join("specs/001-pay/spec.md")).unwrap();

        assert!(server.affects_analysis(&root.join("specs/001-pay/spec.md")));
        assert!(!server.affects_analysis(&root.join("specs/notes.md")));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn file_uris_round_trip_through_percent_encoding() {
        let path = Path::new("/tmp/a dir/ü.rs");
        let uri = path_to_uri(path).unwrap();
        assert_eq!(uri.as_str(), "file:///tmp/a%20dir/%C3%BC.rs");
        assert_eq!(uri_to_path(uri.as_str()).unwrap(), path);
        assert_eq!(
            uri_to_path("file:///c%3A/src/lib.rs").unwrap(),
            Path::new("c:/src/lib.rs")
        );
        assert_eq!(uri_to_path("untitled:Untitled-1"), None);
    }

    /// A git worktree or nested checkout without `ply.toml` must not climb
    /// past its `.git` boundary into an ancestor directory's `ply.toml`.
    #[test]
    fn workspace_root_stops_at_git_boundary_instead_of_climbing_to_parent_ply_toml() {
        let base = std::env::temp_dir().join(format!("ply-lsp-worktree-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let wt = base.join("worktrees/feature");
        let sub = wt.join("src");
        fs::create_dir_all(&sub).unwrap();
        fs::write(base.join("ply.toml"), "[project]\nname = \"parent\"\n").unwrap();
        // Worktrees have a `.git` file; normal checkouts have a `.git` directory.
        fs::write(wt.join(".git"), "gitdir: ../../.git/worktrees/feature\n").unwrap();

        let params = InitializeParams::default();
        assert_eq!(workspace_root(&params, &sub), sub);

        // Once the worktree itself holds `ply.toml`, walking up finds it inside `.git`.
        fs::write(wt.join("ply.toml"), "[project]\nname = \"wt\"\n").unwrap();
        assert_eq!(workspace_root(&params, &sub), wt);
        fs::remove_dir_all(&base).unwrap();
    }
}
