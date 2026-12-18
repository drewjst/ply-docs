//! Links from docs to code that a team keeps outside its docs.
//!
//! `.ply/links.toml` lists entries that each name docs and the code that they
//! are about. A doc that another tool manages has no anchor, and the tool
//! rewrites the file, so a link is the way to give such a doc to an agent
//! with no edit to it. `docs/specs/v0.3.x-doc-links-and-search.md` defines
//! the file.
//!
//! A link is relevance and nothing else. It sets no kind, status, authority,
//! or lock flag, it never brings back a doc that is out of force, and it adds
//! nothing to the lock. Nothing here knows the layout of any tool: an entry
//! names docs by path.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use toml::Spanned;
use walkdir::WalkDir;

use crate::config_diff::plain_root;
use crate::graph::{is_skipped_doc_dir_name, KnowledgeGraph};
use crate::model::Document;
use crate::parser::DocOutline;
use crate::report::join_english;
use crate::sources::{glob_matches, validate_glob};
use crate::verify::{Diagnostic, Severity};

/// Where the links are stored, next to the lock.
pub const LINKS_PATH: &str = ".ply/links.toml";

/// An entry's `doc` matches no doc that Ply reads.
pub const LINK_NO_DOC: &str = "W_LINK_NO_DOC";
/// An entry's `doc` matches only docs that are out of force. A note, because
/// archiving a change is normal and must not fail `--strict`.
pub const LINK_RETIRED_DOC: &str = "N_LINK_RETIRED_DOC";
/// A `code` path of an entry matches no file. A note when no doc of the entry
/// is current, because a proposal often names code that doesn't exist yet.
pub const LINK_NO_CODE: &str = "W_LINK_NO_CODE";
/// An entry's `section` isn't a heading of its doc, or is there twice.
pub const LINK_NO_SECTION: &str = "W_LINK_NO_SECTION";
/// A change removes or narrows an entry whose doc is still in force. Only
/// `ply diff` reports it.
pub const LINK_REMOVED: &str = "W_LINK_REMOVED";

/// True for the codes that this module reports. Each is about an entry in
/// [`LINKS_PATH`], so `ply ack`, which writes only the lock, clears none.
pub fn is_link_code(code: &str) -> bool {
    matches!(
        code,
        LINK_NO_DOC | LINK_RETIRED_DOC | LINK_NO_CODE | LINK_NO_SECTION | LINK_REMOVED
    )
}

/// One entry of [`LINKS_PATH`]: the docs that match `doc` are about the code
/// that matches `code`.
#[derive(Debug, Clone)]
pub struct Link {
    /// A path or a glob from the repository root, as a path rule has.
    pub doc: String,
    /// The heading line of the section that the link is about, if it names
    /// one. Only an entry whose `doc` has no wildcard can.
    pub section: Option<String>,
    /// Paths or globs from the repository root. They match a path and not the
    /// symbol index, so a link covers a file that Ply doesn't index.
    pub code: Vec<String>,
    /// The entry's line in the file, or 0 when it isn't known.
    pub line: usize,
}

/// Where an entry sits in the file says nothing about what it links.
impl PartialEq for Link {
    fn eq(&self, other: &Self) -> bool {
        (&self.doc, &self.section, &self.code) == (&other.doc, &other.section, &other.code)
    }
}

impl Eq for Link {}

/// The entries of [`LINKS_PATH`], in file order. A repository without the
/// file has none, and every command then works as it did before links.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Links {
    entries: Vec<Link>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLinks {
    #[serde(default)]
    links: Vec<Spanned<RawLink>>,
}

/// An entry as written. The four keys after `code` are read only so that an
/// entry that sets one fails with an error that says why, in place of serde's
/// "unknown field".
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLink {
    doc: String,
    section: Option<String>,
    code: Option<Vec<String>>,
    authority: Option<toml::Value>,
    kind: Option<toml::Value>,
    status: Option<toml::Value>,
    lock: Option<toml::Value>,
}

fn has_wildcard(glob: &str) -> bool {
    glob.contains(['*', '?'])
}

/// How many path segments `glob` has before its first wildcard. A mapping
/// with more of them names its code more exactly, so `src/auth/**` ranks
/// ahead of `src/**`.
pub(crate) fn literal_segments(glob: &str) -> usize {
    glob.split('/').take_while(|s| !has_wildcard(s)).count()
}

impl Links {
    /// Reads [`LINKS_PATH`], or returns no links when the repository has no
    /// such file.
    ///
    /// # Errors
    ///
    /// A file that can't be read or that [`Links::parse`] refuses is an
    /// error. Ignoring it would drop every link without a word.
    pub fn load(repo_root: &Path) -> Result<Self> {
        let path = repo_root.join(LINKS_PATH);
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw =
            fs::read_to_string(&path).with_context(|| format!("failed to read {LINKS_PATH}"))?;
        Self::parse(&raw).with_context(|| format!("failed to parse {LINKS_PATH}"))
    }

    /// Parses the text of a links file, such as the one at another commit.
    ///
    /// # Errors
    ///
    /// Every key that Ply doesn't know is an error, as in `ply.toml`: a
    /// misspelled `code` would otherwise link nothing and say nothing. An
    /// entry that sets `authority`, `kind`, `status`, or `lock` is an error
    /// that names the entry, because a link says what code a doc is about and
    /// never what the doc is.
    pub fn parse(raw: &str) -> Result<Self> {
        let file: RawLinks = toml::from_str(raw)?;
        let mut entries = Vec::new();
        for (i, entry) in file.links.into_iter().enumerate() {
            let line = raw[..entry.span().start.min(raw.len())]
                .bytes()
                .filter(|b| *b == b'\n')
                .count()
                + 1;
            let entry = entry.into_inner();
            let name = format!("entry {} (`doc = \"{}\"`, line {line})", i + 1, entry.doc);
            let refused = [
                ("authority", entry.authority.is_some()),
                ("kind", entry.kind.is_some()),
                ("status", entry.status.is_some()),
                ("lock", entry.lock.is_some()),
            ];
            if let Some((key, _)) = refused.iter().find(|(_, set)| *set) {
                bail!(
                    "{name} sets `{key}`, and a link can't: it says what code a doc is about. \
                     A doc's kind, status, and lock flag come from its frontmatter or from a path \
                     rule in `ply.toml`, and binding authority only from its frontmatter"
                );
            }
            validate_glob(&entry.doc).map_err(|why| anyhow::anyhow!("{name}: `doc`: {why}"))?;
            let code = entry.code.unwrap_or_default();
            if code.is_empty() {
                bail!("{name} names no `code`, so it links the doc to nothing");
            }
            for glob in &code {
                validate_glob(glob)
                    .map_err(|why| anyhow::anyhow!("{name}: `code` path `{glob}`: {why}"))?;
            }
            if let Some(section) = &entry.section {
                if has_wildcard(&entry.doc) {
                    bail!(
                        "{name} sets `section`, which needs a `doc` without `*` or `?`: a heading \
                         belongs to one doc"
                    );
                }
                if section.trim().is_empty() {
                    bail!(
                        "{name} sets an empty `section`; leave the key out to link the whole doc"
                    );
                }
            }
            entries.push(Link {
                doc: entry.doc,
                section: entry.section.map(|s| s.trim().to_string()),
                code,
                line,
            });
        }
        Ok(Self { entries })
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[Link] {
        &self.entries
    }

    /// The entries whose `doc` matches the path of `doc`.
    pub(crate) fn of<'a>(&'a self, doc: &'a Document) -> impl Iterator<Item = &'a Link> {
        let path = plain_root(&doc.path.to_string_lossy());
        (self.entries.iter()).filter(move |link| glob_matches(&link.doc, &path))
    }

    /// Whether an entry links `doc` to a file that exists. A link that
    /// matches no file covers nothing, so it must not count as a link.
    pub(crate) fn link_to_code(&self, repo_root: &Path, doc: &Document, files: &mut Files) -> bool {
        self.of(doc)
            .flat_map(|link| &link.code)
            .any(|glob| files.any(repo_root, glob))
    }
}

/// The line of the one heading of `doc` whose line is `heading`.
///
/// # Errors
///
/// How many headings match, when it isn't one: no heading, or several that
/// the link can't tell apart.
pub(crate) fn section_line(doc: &Document, heading: &str) -> Result<usize, usize> {
    let outline = DocOutline::of(&doc.body, doc.body_line_offset);
    let found: Vec<usize> = (outline.headings.iter())
        .filter(|h| h.text == heading)
        .map(|h| h.line)
        .collect();
    match found[..] {
        [line] => Ok(line),
        _ => Err(found.len()),
    }
}

/// The line of the part of `doc` that a link's `section` names, for a slice
/// to deliver. The title's section is the whole doc, so a link that names the
/// title is about the whole doc, as a link without `section` is.
fn part_line(doc: &Document, heading: &str) -> Option<usize> {
    let line = section_line(doc, heading).ok()?;
    let outline = DocOutline::of(&doc.body, doc.body_line_offset);
    let title = (outline.headings.iter()).find(|h| h.level == 1);
    (title.map(|h| h.line) != Some(line)).then_some(line)
}

/// Whether `rel`, a path from the repository root, resolves to a place in
/// the repository. A symbolic link can lead out of it, and a `code` path is a
/// claim about this repository, as the path of a file anchor is.
fn inside(repo_root: &Path, rel: impl AsRef<Path>) -> bool {
    let root = repo_root.canonicalize();
    let real = repo_root.join(rel).canonicalize();
    matches!((root, real), (Ok(root), Ok(real)) if real.starts_with(&root))
}

/// Whether each part of `rel` is spelled as its folder lists it. On a file
/// system that ignores case, a path in another case names the file too, and
/// no target path has that spelling, so the link would match a file here and
/// no target in `ply context`.
pub(crate) fn spelled(repo_root: &Path, rel: &str) -> bool {
    let mut dir = repo_root.to_path_buf();
    for part in rel.split('/').filter(|part| !part.is_empty()) {
        let listed = fs::read_dir(&dir).is_ok_and(|entries| {
            (entries.flatten()).any(|entry| entry.file_name().to_str() == Some(part))
        });
        if !listed {
            return false;
        }
        dir.push(part);
    }
    true
}

/// The files of the repository that each glob matches, read once for each
/// glob. Folders that the doc walk skips, such as `.git` and `node_modules`,
/// are skipped here too, unless the glob names one before its first wildcard.
#[derive(Default)]
pub(crate) struct Files {
    by_glob: HashMap<String, Vec<String>>,
}

impl Files {
    fn of(&mut self, repo_root: &Path, glob: &str) -> &[String] {
        self.by_glob
            .entry(glob.to_string())
            .or_insert_with(|| files_matching(repo_root, glob))
    }

    fn any(&mut self, repo_root: &Path, glob: &str) -> bool {
        !self.of(repo_root, glob).is_empty()
    }
}

/// Every file below `dir`, a folder relative to the repository, as a path
/// from the repository root. A `dir` that a link leads out of the repository
/// holds none, and the walk follows no link to a folder, so it stays inside
/// the repository.
pub(crate) fn files_below(repo_root: &Path, dir: &str) -> Vec<String> {
    let start = repo_root.join(dir);
    let mut files = Vec::new();
    if !inside(repo_root, dir) {
        return files;
    }
    let walk = WalkDir::new(&start)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0
                || !e.file_type().is_dir()
                || !is_skipped_doc_dir_name(&e.file_name().to_string_lossy())
        });
    // A folder that can't be read holds no file that a link is known to cover.
    for entry in walk.flatten() {
        if !entry.path().is_file() {
            continue;
        }
        if let Ok(rel) = entry.path().strip_prefix(repo_root) {
            // The walk skips linked folders, but is_file follows file links.
            if entry.path_is_symlink() && !inside(repo_root, rel) {
                continue;
            }
            files.push(plain_root(&rel.to_string_lossy()));
        }
    }
    files
}

/// The files that `glob` matches. A folder isn't one: a glob without `/**`
/// names the folder itself, which holds no text of its own.
fn files_matching(repo_root: &Path, glob: &str) -> Vec<String> {
    let literal: Vec<&str> = (glob.split('/')).take_while(|s| !has_wildcard(s)).collect();
    let start = literal.join("/");
    if !spelled(repo_root, &start) {
        return Vec::new();
    }
    if literal.len() == glob.split('/').count() {
        let is_file = inside(repo_root, &start) && repo_root.join(&start).is_file();
        return is_file.then_some(start).into_iter().collect();
    }
    let mut files = files_below(repo_root, &start);
    files.retain(|file| glob_matches(glob, file));
    files
}

fn diagnostic(
    severity: Severity,
    code: &'static str,
    link: &Link,
    doc: Option<&Document>,
    message: String,
    help: String,
) -> Diagnostic {
    Diagnostic {
        severity,
        code,
        message,
        path: LINKS_PATH.to_string(),
        line: link.line,
        help: Some(help),
        doc: doc.map(|d| d.id.clone()),
        anchor: None,
    }
}

/// Resolves every entry of the graph's links and reports each one that
/// links nothing, or less than it says. Such an entry would otherwise look
/// like coverage.
pub(crate) fn stale_links(repo_root: &Path, kg: &KnowledgeGraph) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let inactive = kg.effective_inactive_docs();
    let docs = kg.sorted_docs();
    let mut files = Files::default();
    for link in kg.links.entries() {
        let named = format!("the link `doc = \"{}\"`", link.doc);
        let matched: Vec<&Document> = (docs.iter().copied())
            .filter(|d| glob_matches(&link.doc, &plain_root(&d.path.to_string_lossy())))
            .collect();
        if matched.is_empty() {
            let on_disk = |path: &str| !has_wildcard(path) && spelled(repo_root, path);
            let help = if on_disk(&link.doc) && repo_root.join(&link.doc).is_file() {
                format!(
                    "`{}` exists, and Ply doesn't read it; add its folder to `docs` in `ply.toml`",
                    link.doc
                )
            } else {
                "fix the path, or remove the entry".to_string()
            };
            out.push(diagnostic(
                Severity::Warning,
                LINK_NO_DOC,
                link,
                None,
                format!("{named} matches no doc that Ply reads, so it links nothing"),
                help,
            ));
            continue;
        }
        let live: Vec<&Document> = (matched.into_iter())
            .filter(|d| !inactive.contains(d.id.as_str()))
            .collect();
        let one = match live[..] {
            [doc] => Some(doc),
            _ => None,
        };
        if live.is_empty() {
            out.push(diagnostic(
                Severity::Note,
                LINK_RETIRED_DOC,
                link,
                None,
                format!(
                    "{named} matches only docs that are archived, deprecated, or superseded, so it links nothing: a link never brings such a doc back"
                ),
                "remove the entry, or keep it for the next doc that the path matches".to_string(),
            ));
            continue;
        }
        if let (Some(heading), Some(doc)) = (&link.section, one) {
            if let Err(count) = section_line(doc, heading) {
                let (what, help) = if count == 0 {
                    (
                        "isn't a heading of the doc".to_string(),
                        "write the heading line as the doc has it, with its `#` marks",
                    )
                } else {
                    (
                        format!("is the line of {count} headings of the doc"),
                        "Ply can't tell which one the link is about; rename one of the headings, or remove `section`",
                    )
                };
                out.push(diagnostic(
                    Severity::Warning,
                    LINK_NO_SECTION,
                    link,
                    one,
                    format!(
                        "{named} names the section `{heading}`, which {what}, so the link applies to the whole doc"
                    ),
                    help.to_string(),
                ));
            }
        }
        // A proposal often names code that doesn't exist yet.
        let severity = if live.iter().any(|d| d.status.is_current()) {
            Severity::Warning
        } else {
            Severity::Note
        };
        for glob in &link.code {
            if files.any(repo_root, glob) {
                continue;
            }
            let is_folder = !has_wildcard(glob)
                && spelled(repo_root, glob)
                && inside(repo_root, glob)
                && repo_root.join(glob).is_dir();
            let help = if is_folder {
                format!("`{glob}` is a folder; write `{glob}/**` to link every file in it")
            } else {
                "fix the path, or remove it from `code`".to_string()
            };
            out.push(diagnostic(
                severity,
                LINK_NO_CODE,
                link,
                one,
                format!("{named} names the code `{glob}`, which matches no file"),
                help,
            ));
        }
    }
    out
}

/// What one doc loses when a base entry is removed or narrowed.
struct Loss<'a> {
    doc: &'a Document,
    /// The files that the base entry links to the doc and that no entry links
    /// to it now.
    files: BTreeSet<String>,
}

/// Reports each entry of `base`, the links at the base of a change, that the
/// graph's links no longer cover: for a doc that is still in force, the entry
/// links a file that exists and that no entry links to the doc now. The
/// change takes context away from agents, as a weakened path rule does, and
/// `ply check` can't see it, because it reads only the links that the change
/// leaves.
///
/// The two sets of links are compared by what they do, so an entry that is
/// split, merged, or moved in the file isn't reported.
pub fn removed_links(repo_root: &Path, base: &Links, kg: &KnowledgeGraph) -> Vec<Diagnostic> {
    if *base == kg.links {
        return Vec::new();
    }
    let inactive = kg.effective_inactive_docs();
    let live: Vec<&Document> = (kg.sorted_docs().into_iter())
        .filter(|d| !inactive.contains(d.id.as_str()))
        .collect();
    let mut files = Files::default();
    let mut out = Vec::new();
    for link in base.entries() {
        let mut losses: Vec<Loss> = Vec::new();
        for &doc in &live {
            if !glob_matches(&link.doc, &plain_root(&doc.path.to_string_lossy())) {
                continue;
            }
            let now: Vec<&String> = kg.links.of(doc).flat_map(|l| &l.code).collect();
            let lost: BTreeSet<String> = (link.code.iter())
                .filter(|glob| !now.contains(glob))
                .flat_map(|glob| files.of(repo_root, glob).to_vec())
                .filter(|file| !now.iter().any(|glob| glob_matches(glob, file)))
                .collect();
            if !lost.is_empty() {
                losses.push(Loss { doc, files: lost });
            }
        }
        // A binding doc that a link names is required in the bundle of each
        // file, so each one that loses a link is an item of its own, which
        // the `binding` gate of `ply diff` fails on.
        let (binding, other): (Vec<Loss>, Vec<Loss>) =
            losses.into_iter().partition(|loss| loss.doc.is_binding());
        for loss in binding {
            out.push(removed(link, &[loss]));
        }
        if !other.is_empty() {
            out.push(removed(link, &other));
        }
    }
    out
}

fn removed(link: &Link, losses: &[Loss]) -> Diagnostic {
    let files: BTreeSet<&String> = losses.iter().flat_map(|loss| &loss.files).collect();
    let docs = match losses {
        [loss] => format!("`{}`", plain_root(&loss.doc.path.to_string_lossy())),
        _ => format!("{} docs that match `{}`", losses.len(), link.doc),
    };
    const SHOWN: usize = 3;
    let mut shown: Vec<String> = (files.iter().take(SHOWN))
        .map(|f| format!("`{f}`"))
        .collect();
    if files.len() > SHOWN {
        shown.push(format!("{} more", files.len() - SHOWN));
    }
    let single = match losses {
        [loss] => Some(loss.doc),
        _ => None,
    };
    diagnostic(
        Severity::Warning,
        LINK_REMOVED,
        // The entry is gone from the file, so no line of the file names it.
        &Link { line: 0, ..link.clone() },
        single,
        // Another entry, an anchor, or the doc's kind can still tie the doc
        // to a file, so the message says what the links did and not what
        // `ply context` returns.
        format!(
            "`{LINKS_PATH}` no longer links {docs} to {}, as it did at the base",
            join_english(&shown)
        ),
        "an agent that edits these files might not get the doc any more; restore the entry, or confirm that it isn't needed there. `ply ack` doesn't clear this"
            .to_string(),
    )
}

/// One way that the links tie a doc to a target of `ply context`.
pub(crate) struct Mapped<'a> {
    /// The index of the target.
    pub target: usize,
    /// The `code` path that matches the target.
    pub glob: &'a str,
    /// The line of the heading that the entry names, when the doc has that
    /// heading once and it isn't the title. Without one, the link is about
    /// the whole doc.
    pub section: Option<usize>,
}

impl Links {
    /// Every way that an entry links `doc` to one of `targets`. Each target
    /// is the list of files that one target path stands for: the path itself,
    /// or the files in it when it's a folder.
    pub(crate) fn mapped<'a>(
        &'a self,
        doc: &'a Document,
        targets: &[Vec<String>],
    ) -> Vec<Mapped<'a>> {
        let mut found = Vec::new();
        for link in self.of(doc) {
            let section = (link.section.as_deref()).and_then(|h| part_line(doc, h));
            for (target, files) in targets.iter().enumerate() {
                for glob in &link.code {
                    if files.iter().any(|file| glob_matches(glob, file)) {
                        found.push(Mapped {
                            target,
                            glob,
                            section,
                        });
                    }
                }
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ply_ast::SymbolIndex;

    use super::*;
    use crate::config::PlyConfig;
    use crate::graph::{CompiledContext, Relevance, RelevanceOrigin};
    use crate::lock::{build_lock, Lock, LockState};
    use crate::model::{Authority, DocKind, DocStatus, Evidence};
    use crate::verify::{verify, Report};

    const LOGIN: &str = "src/auth/login.swift";

    struct Repo {
        root: PathBuf,
    }

    impl Repo {
        /// A repository with one source file, in a language that Ply
        /// doesn't index.
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("ply-links-{name}-{}", std::process::id()));
            if root.exists() {
                fs::remove_dir_all(&root).unwrap();
            }
            fs::create_dir_all(&root).unwrap();
            let repo = Repo { root };
            repo.write(LOGIN, "func login() {}\n");
            repo
        }

        fn write(&self, rel: &str, text: &str) {
            let path = self.root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn links(&self, text: &str) {
            self.write(LINKS_PATH, text);
        }

        fn cfg(&self) -> PlyConfig {
            PlyConfig::load_or_default(&self.root).unwrap()
        }

        fn graph(&self) -> KnowledgeGraph {
            KnowledgeGraph::build_from_repo(&self.root, &self.cfg()).unwrap()
        }

        fn syms(&self) -> SymbolIndex {
            SymbolIndex::build_from_repo(&self.root, &self.cfg().project.code).unwrap()
        }

        fn lock(&self) -> Lock {
            build_lock(&self.root, &self.graph(), &self.syms())
        }

        fn context(&self, target: &str) -> CompiledContext {
            let cfg = self.cfg();
            let targets = [target.to_string()];
            self.graph()
                .compile_context(&self.root, &targets, &self.syms(), &cfg, None, None)
        }

        /// The check of a repository whose lock is up to date.
        fn check(&self) -> Report {
            let lock = LockState::Loaded(self.lock());
            verify(&self.root, &self.graph(), &self.syms(), &lock, &self.cfg())
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn entry(doc: &str, code: &[&str]) -> String {
        let code: Vec<String> = code.iter().map(|c| format!("\"{c}\"")).collect();
        format!("[[links]]\ndoc = \"{doc}\"\ncode = [{}]\n", code.join(", "))
    }

    fn paths(ctx: &CompiledContext) -> Vec<&str> {
        ctx.slices.iter().map(|s| s.path.as_str()).collect()
    }

    /// Every diagnostic but the note that the fixture's Swift file causes.
    fn found(report: &Report) -> Vec<(&'static str, Severity, usize)> {
        (report.diagnostics.iter())
            .filter(|d| d.code != "N_UNINDEXED_SOURCES")
            .map(|d| (d.code, d.severity, d.line))
            .collect()
    }

    /// The reason for links: a doc that another tool manages has no anchor,
    /// and an anchor that a team adds is gone after the tool rewrites the
    /// file. The link reaches the doc from outside it. It says why the doc
    /// is here and nothing more: with no anchor, nothing detects that the
    /// doc's claims stopped being true, so the evidence stays `prose`.
    #[test]
    fn a_doc_with_no_anchor_reaches_the_bundle_through_a_link() {
        let repo = Repo::new("mapping");
        let text = "# Auth\n\nA session expires after 30 minutes.\n";
        repo.write("docs/auth.md", text);
        repo.write("src/pay.swift", "func pay() {}\n");

        // Control: nothing ties the doc to the file.
        let before = repo.context(LOGIN);
        assert!(before.slices.is_empty(), "{:?}", paths(&before));
        assert_eq!(before.coverage.targets[0].linked_docs, 0);

        repo.links(&entry("docs/auth.md", &["src/auth/**"]));
        let ctx = repo.context(LOGIN);
        assert_eq!(paths(&ctx), ["docs/auth.md"]);
        let slice = &ctx.slices[0];
        assert_eq!(
            slice.relevance,
            [Relevance {
                origin: RelevanceOrigin::Mapping,
                detail: "src/auth/**".to_string(),
            }]
        );
        let json = serde_json::to_value(slice).unwrap();
        assert_eq!(json["relevance"][0]["origin"], "mapping");
        assert_eq!(slice.evidence, Evidence::Prose);
        assert_eq!(slice.authority, Authority::Advisory);
        assert!(ctx.markdown().contains("**Why:** mapped to `src/auth/**`"));
        // The link matches a path, so it covers a file that Ply doesn't index.
        assert!(!ctx.coverage.targets[0].indexed);
        assert_eq!(ctx.coverage.targets[0].linked_docs, 1);

        assert!(repo.context("src/pay.swift").slices.is_empty());
        assert_eq!(
            fs::read_to_string(repo.root.join("docs/auth.md")).unwrap(),
            text
        );
        // A link is no anchor: the check verifies nothing through it.
        let report = repo.check();
        assert_eq!(report.verified_anchors, 0);
        assert!(found(&report).is_empty(), "{:?}", found(&report));
    }

    /// OpenSpec keeps the spec that is in force and each change to it in
    /// folders that end the same way, so one glob names them all, and Ply
    /// needs no rule about OpenSpec to link them. Archiving the change moves
    /// its files. The entry then matches an archived doc too, which is normal
    /// and must not fail the check that runs on every pull request.
    #[test]
    fn one_entry_links_a_living_spec_and_its_change_until_the_change_is_archived() {
        let repo = Repo::new("openspec");
        let living = "openspec/specs/auth/spec.md";
        let delta = "openspec/changes/add-mfa/specs/auth/spec.md";
        repo.write(
            living,
            "# Auth\n\n### Requirement: Session expiry\n\nA session MUST expire.\n",
        );
        repo.write(
            delta,
            "# Delta for Auth\n\n## ADDED Requirements\n\n### Requirement: MFA\n",
        );
        repo.write("openspec/changes/add-mfa/proposal.md", "# Add MFA\n");
        repo.links(&entry("openspec/**/specs/auth/spec.md", &["src/auth/**"]));

        let ctx = repo.context(LOGIN);
        // The spec in force comes first, and the proposal says what it is.
        assert_eq!(paths(&ctx), [living, delta]);
        assert_eq!(ctx.slices[0].status, DocStatus::Active);
        assert_eq!(ctx.slices[1].status, DocStatus::Proposed);
        let report = repo.check();
        assert!(found(&report).is_empty(), "{:?}", found(&report));

        let archived = repo
            .root
            .join("openspec/changes/archive/2026-12-17-add-mfa");
        fs::create_dir_all(archived.parent().unwrap()).unwrap();
        fs::rename(repo.root.join("openspec/changes/add-mfa"), archived).unwrap();

        let ctx = repo.context(LOGIN);
        assert_eq!(paths(&ctx), [living]);
        assert_eq!(ctx.pruned_inactive_docs, 2);
        assert_eq!(ctx.coverage.targets[0].linked_docs, 1);
        let report = repo.check();
        assert!(report.passes(true), "{:?}", found(&report));
        assert!(found(&report).is_empty(), "{:?}", found(&report));
    }

    /// A link names a doc by its path, so no part of it depends on which
    /// tool wrote the doc. Each tool's folder is read by its preset here, and
    /// the link changes nothing that the preset set.
    #[test]
    fn the_same_entry_format_links_docs_of_every_source() {
        let repo = Repo::new("sources");
        let docs = [
            (".kiro/specs/auth/requirements.md", DocKind::Spec),
            ("docs/auth.md", DocKind::Doc),
            ("openspec/specs/auth/spec.md", DocKind::Spec),
            ("specs/001-auth/spec.md", DocKind::Spec),
        ];
        repo.write(".specify/memory/constitution.md", "# Constitution\n");
        let mut links = String::new();
        for (path, _) in docs {
            repo.write(path, "# Auth\n\nA session expires after 30 minutes.\n");
            links.push_str(&entry(path, &["src/auth/**"]));
        }
        repo.links(&links);

        let ctx = repo.context(LOGIN);
        let mut got: Vec<(&str, DocKind)> = (ctx.slices.iter())
            .map(|s| (s.path.as_str(), s.kind))
            .collect();
        got.sort_by_key(|(path, _)| *path);
        assert_eq!(got, docs);
        for slice in &ctx.slices {
            assert_eq!(slice.relevance[0].origin, RelevanceOrigin::Mapping);
            assert_eq!(slice.evidence, Evidence::Prose, "{}", slice.path);
            assert_eq!(slice.authority, Authority::Advisory, "{}", slice.path);
        }
        // The constitution has no entry, so it's the one doc without a link.
        assert_eq!(ctx.coverage.unlinked_docs, 1);
        let report = repo.check();
        assert!(found(&report).is_empty(), "{:?}", found(&report));
    }

    /// Rule 1 of `inv/agent-authority-boundaries`: a doc that is out of
    /// force never reaches an agent. A link is a person's word that a doc is
    /// about a file, and it would be the easiest way to hand an agent a dead
    /// decision as if it were current.
    #[test]
    fn a_link_cannot_bring_back_a_doc_that_is_out_of_force() {
        let repo = Repo::new("retired");
        let docs = [
            (
                "openspec/changes/archive/2026-01-01-old/design.md",
                "# Old\n",
            ),
            (
                "docs/deprecated.md",
                "---\nstatus: deprecated\n---\n# Deprecated\n",
            ),
            (
                "docs/replaced.md",
                "---\nsuperseded_by: docs/current\n---\n# Replaced\n",
            ),
            ("docs/current.md", "# Current\n"),
        ];
        let mut links = String::new();
        for (path, text) in docs {
            repo.write(path, text);
            links.push_str(&entry(path, &["src/auth/**"]));
        }
        repo.links(&links);

        let ctx = repo.context(LOGIN);
        assert_eq!(paths(&ctx), ["docs/current.md"]);
        assert_eq!(ctx.pruned_inactive_docs, 3);
        assert!(ctx.omitted.is_empty(), "{:?}", ctx.omitted);
        assert_eq!(ctx.coverage.targets[0].linked_docs, 1);

        // Each such entry is named, as a note: archiving a change is normal.
        let report = repo.check();
        let note = (LINK_RETIRED_DOC, Severity::Note);
        assert_eq!(
            found(&report),
            [
                (note.0, note.1, 1),
                (note.0, note.1, 4),
                (note.0, note.1, 7)
            ]
        );
        assert!(report.passes(true));
    }

    /// A path rule says what a doc is, and a link says what code it's about.
    /// If a link could set an authority, a line in a file that a command
    /// writes could bind agents, and ADR-002 lets only a doc's own
    /// frontmatter do that. The error names the entry, because a file can
    /// hold hundreds.
    #[test]
    fn an_entry_cannot_say_what_a_doc_is() {
        let good = entry("docs/a.md", &["src/**"]);
        for (key, value) in [
            ("authority", "\"binding\""),
            ("kind", "\"invariant\""),
            ("status", "\"active\""),
            ("lock", "false"),
        ] {
            let raw = format!(
                "{good}\n{}{key} = {value}\n",
                entry("docs/b.md", &["src/**"])
            );
            let err = format!("{:#}", Links::parse(&raw).unwrap_err());
            assert!(
                err.contains(&format!(
                    "entry 2 (`doc = \"docs/b.md\"`, line 5) sets `{key}`, and a link can't"
                )),
                "{err}"
            );
        }

        // A link also changes nothing about the doc that it names: a doc
        // that says it's advisory stays one that an agent may edit.
        let repo = Repo::new("is");
        repo.write("docs/a.md", "---\nkind: spec\n---\n# A\n");
        repo.links(&entry("docs/a.md", &["src/auth/**"]));
        let ctx = repo.context(LOGIN);
        assert_eq!(ctx.slices[0].authority, Authority::Advisory);
        assert!(ctx.slices[0].editable_by_agent);
        assert!(repo.check().binding_docs.is_empty());
    }

    /// A key that Ply ignored would link nothing and say nothing: `codes`
    /// for `code` leaves an entry that looks like coverage. Every command
    /// stops on such a file and names it, as for `ply.toml`.
    #[test]
    fn a_links_file_that_ply_cannot_follow_is_an_error() {
        let wrong = [
            (
                "[[links]]\ndoc = \"docs/a.md\"\ncodes = [\"src/**\"]\n",
                "unknown field `codes`",
            ),
            (
                "[[link]]\ndoc = \"docs/a.md\"\ncode = [\"src/**\"]\n",
                "unknown field `link`",
            ),
            // External anchors are Step 3 of the spec, and aren't read yet.
            (
                "[[links]]\ndoc = \"docs/a.md\"\ncode = [\"src/**\"]\nanchors = [\"sym:a\"]\n",
                "unknown field `anchors`",
            ),
            ("[[links]]\ndoc = \"docs/a.md\"\n", "names no `code`"),
            (
                "[[links]]\ndoc = \"docs/a.md\"\ncode = []\n",
                "names no `code`",
            ),
            ("[[links]]\ncode = [\"src/**\"]\n", "missing field `doc`"),
            (
                "[[links]]\ndoc = \"docs/*.md\"\nsection = \"## A\"\ncode = [\"src/**\"]\n",
                "sets `section`, which needs a `doc` without `*` or `?`",
            ),
            (
                "[[links]]\ndoc = \"../a.md\"\ncode = [\"src/**\"]\n",
                "`doc`: the path glob contains `..`",
            ),
            (
                "[[links]]\ndoc = \"docs/a.md\"\ncode = [\"/src/**\"]\n",
                "`code` path `/src/**`",
            ),
            (
                "[[links]]\ndoc = \"docs/a.md\"\ncode = [\"src/{a,b}/**\"]\n",
                "`{` is not supported",
            ),
        ];
        for (raw, expected) in wrong {
            let err = format!("{:#}", Links::parse(raw).unwrap_err());
            assert!(err.contains(expected), "{raw}: {err}");
        }

        let repo = Repo::new("refused");
        repo.write("docs/a.md", "# A\n");
        repo.links(wrong[0].0);
        let err = KnowledgeGraph::build_from_repo(&repo.root, &repo.cfg())
            .err()
            .expect("a graph without the links would hide the mistake");
        assert!(
            format!("{err:#}").contains("failed to parse .ply/links.toml"),
            "{err:#}"
        );

        // An empty file, and one with only a comment, hold no entry.
        assert!(Links::parse("").unwrap().is_empty());
        assert!(Links::parse("# No links yet.\n").unwrap().is_empty());
    }

    /// A link that matches nothing covers nothing. Unreported, it would look
    /// like coverage: the entry is in the file, and no agent ever gets the
    /// doc. Each way that an entry can go stale has its own code, and the
    /// two that are normal in a healthy repository are notes.
    #[test]
    fn each_stale_link_is_reported_for_its_case() {
        let repo = Repo::new("stale");
        repo.write(
            "docs/auth.md",
            "# Auth\n\n## Once\n\nText.\n\n## Twice\n\nOne.\n\n## Twice\n\nTwo.\n",
        );
        repo.write("docs/draft.md", "---\nstatus: proposed\n---\n# Draft\n");
        repo.write("docs/old.md", "---\nstatus: archived\n---\n# Old\n");
        repo.write("README.md", "# Readme\n");
        let section = |heading: &str| {
            format!(
                "{}section = \"{heading}\"\n",
                entry("docs/auth.md", &["src/auth/**"])
            )
        };
        let entries = [
            entry("docs/missing.md", &["src/**"]),
            entry("README.md", &["src/**"]),
            entry("docs/old.md", &["src/**"]),
            entry("docs/auth.md", &["src/auth", "src/gone/**", LOGIN]),
            entry("docs/draft.md", &["src/next/**"]),
            section("## Missing"),
            section("## Twice"),
            section("## Once"),
        ];
        repo.links(&entries.join("\n"));

        let report = repo.check();
        let (warning, note) = (Severity::Warning, Severity::Note);
        assert_eq!(
            found(&report),
            [
                (LINK_NO_DOC, warning, 1),
                (LINK_NO_DOC, warning, 5),
                (LINK_RETIRED_DOC, note, 9),
                (LINK_NO_CODE, warning, 13),
                (LINK_NO_CODE, warning, 13),
                // A proposal often names code that doesn't exist yet.
                (LINK_NO_CODE, note, 17),
                (LINK_NO_SECTION, warning, 21),
                (LINK_NO_SECTION, warning, 26),
            ]
        );
        assert!(!report.passes(true));
        let text = |i: usize| {
            let d = &report.diagnostics[i];
            assert_eq!(d.path, LINKS_PATH);
            format!("{} | {}", d.message, d.help.as_deref().unwrap())
        };
        assert!(
            text(1).contains("`README.md` exists, and Ply doesn't read it"),
            "{}",
            text(1)
        );
        assert!(text(3).contains("names the code `src/auth`"), "{}", text(3));
        assert!(
            text(3).contains("write `src/auth/**` to link every file in it"),
            "{}",
            text(3)
        );
        assert!(
            text(4).contains("names the code `src/gone/**`"),
            "{}",
            text(4)
        );
        assert!(
            text(6).contains("`## Missing`, which isn't a heading of the doc"),
            "{}",
            text(6)
        );
        assert!(
            text(6).contains("the link applies to the whole doc"),
            "{}",
            text(6)
        );
        assert!(text(7).contains("is the line of 2 headings"), "{}", text(7));
        // An item about one doc names it, so a report can show its owners.
        assert_eq!(report.diagnostics[3].doc.as_deref(), Some("docs/auth"));

        // The notes alone don't fail the strict check.
        repo.links(&[entries[2].as_str(), &entries[4], &entries[7]].join("\n"));
        let report = repo.check();
        assert_eq!(found(&report).len(), 2, "{:?}", found(&report));
        assert!(report.passes(true));
    }

    /// macOS and Windows ignore case in a path by default, so a `code` path
    /// in another case names a file there. A target path has the file's own
    /// spelling, which the glob doesn't match. Such an entry would pass the
    /// check on a laptop, link nothing, and fail the check on Linux in CI.
    #[test]
    fn a_path_in_another_case_matches_no_file() {
        let repo = Repo::new("case");
        repo.write("docs/auth.md", "# Auth\n");
        let wrong = ["src/Auth/login.swift", "src/AUTH/**", "SRC/auth"];
        repo.links(
            &[
                entry("docs/auth.md", &wrong),
                entry("Docs/auth.md", &[LOGIN]),
            ]
            .join("\n"),
        );
        let report = repo.check();
        let warning = Severity::Warning;
        assert_eq!(
            found(&report),
            [
                (LINK_NO_CODE, warning, 1),
                (LINK_NO_CODE, warning, 1),
                (LINK_NO_CODE, warning, 1),
                (LINK_NO_DOC, warning, 5),
            ]
        );
        // The help names no path that would fail the same way.
        for d in &report.diagnostics {
            let help = d.help.as_deref().unwrap_or_default();
            assert!(!help.contains("SRC/auth/**"), "{help}");
            assert!(!help.contains("`Docs/auth.md` exists"), "{help}");
        }
        assert!(repo.context(LOGIN).slices.is_empty());

        // Control: the same paths as the file system spells them.
        repo.links(&entry("docs/auth.md", &[LOGIN, "src/auth/**"]));
        assert!(found(&repo.check()).is_empty());
        assert_eq!(paths(&repo.context(LOGIN)), ["docs/auth.md"]);
    }

    /// A `code` path is a claim about this repository, as the path of a
    /// file anchor is. A folder that is a link to a place outside it would
    /// otherwise count the files there as covered code, and `ply diff`
    /// would print their names in a pull request's report. A link that
    /// stays inside the repository names files of the same commit.
    #[cfg(unix)]
    #[test]
    fn a_code_path_that_leaves_the_repository_matches_no_file() {
        use std::os::unix::fs::symlink;

        let repo = Repo::new("outside");
        let outside = repo.root.with_extension("elsewhere");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "x").unwrap();
        symlink(&outside, repo.root.join("vendor")).unwrap();
        symlink(repo.root.join("src/auth"), repo.root.join("alias")).unwrap();
        repo.write("docs/auth.md", "# Auth\n");
        let leaving = ["vendor/**", "vendor/secret.txt"];

        repo.links(&entry(
            "docs/auth.md",
            &[leaving[0], leaving[1], "alias/**"],
        ));
        let checked = found(&repo.check());
        let folder = repo.context("vendor").coverage.targets[0].linked_docs;
        let inside = repo.context("alias").coverage.targets[0].linked_docs;
        let base = Links::parse(&entry("docs/auth.md", &leaving)).unwrap();
        repo.links("");
        let removed = removed_links(&repo.root, &base, &repo.graph());
        fs::remove_dir_all(&outside).unwrap();

        let warning = Severity::Warning;
        assert_eq!(
            checked,
            [(LINK_NO_CODE, warning, 1), (LINK_NO_CODE, warning, 1)]
        );
        assert_eq!((folder, inside), (0, 1));
        assert!(removed.is_empty(), "{removed:?}");
    }

    /// Guarantee of `inv/zero-ceremony`: the links file is optional. Without
    /// it, the lock and the check are what they were before links existed.
    /// With it, the lock is still the same, because a link is declared and
    /// not checked: it gets no record, and it can't make a doc binding.
    #[test]
    fn a_repository_without_a_links_file_is_unchanged() {
        let repo = Repo::new("absent");
        repo.write(
            "src/lib.rs",
            "pub fn charge(amount: u64) -> u64 { amount }\n",
        );
        repo.write(
            "docs/rule.md",
            "---\nid: inv/charge\nkind: invariant\n---\n# Charge\n\n[[sym:charge]] adds the fee.\n",
        );
        repo.write("docs/notes.md", "# Notes\n\nNo anchor here.\n");

        assert!(Links::load(&repo.root).unwrap().is_empty());
        assert!(repo.graph().links.is_empty());
        let lock = repo.lock();
        let before = repo.check();
        assert!(found(&before).is_empty(), "{:?}", found(&before));
        let bundle = repo.context("src/lib.rs").markdown();
        // No doc is tied to the file by a link, in the bundle or its counts.
        assert!(!bundle.contains("mapped to"), "{bundle}");

        repo.links(&entry("docs/notes.md", &["src/**"]));
        assert_eq!(repo.lock(), lock);
        assert_eq!(repo.lock().render().unwrap(), lock.render().unwrap());
        let after = repo.check();
        assert!(found(&after).is_empty(), "{:?}", found(&after));
        assert_eq!(after.verified_anchors, before.verified_anchors);
        assert_eq!(after.binding_docs, before.binding_docs);
    }

    /// `ply context --for` takes a folder too. A link names files, so a
    /// folder is linked through the files in it, as a symbol anchor reaches
    /// a folder through the files that declare the symbol.
    #[test]
    fn a_link_reaches_a_target_folder_through_the_files_in_it() {
        let repo = Repo::new("folder");
        repo.write("docs/auth.md", "# Auth\n");
        repo.write("assets/site.css", "body {}\n");
        repo.links(&entry("docs/auth.md", &["src/auth/*.swift"]));
        for (target, linked) in [
            ("src/auth", 1),
            ("src", 1),
            (".", 1),
            ("assets", 0),
            ("docs", 0),
        ] {
            let ctx = repo.context(target);
            assert_eq!(ctx.coverage.targets[0].linked_docs, linked, "{target}");
            assert_eq!(ctx.slices.len(), linked, "{target}");
        }
    }

    /// The coverage line tells an agent how many docs could apply without a
    /// link saying so. A link whose code is gone ties its doc to nothing, so
    /// the doc still counts as unlinked.
    #[test]
    fn coverage_counts_a_link_only_when_it_reaches_a_file() {
        let repo = Repo::new("coverage");
        repo.write("docs/auth.md", "# Auth\n");
        repo.write("src/pay.swift", "func pay() {}\n");
        let unlinked = |repo: &Repo| repo.context("src/pay.swift").coverage.unlinked_docs;
        assert_eq!(unlinked(&repo), 1);
        repo.links(&entry("docs/auth.md", &["src/gone/**"]));
        assert_eq!(unlinked(&repo), 1);
        repo.links(&entry("docs/auth.md", &["src/auth/**"]));
        assert_eq!(unlinked(&repo), 0);
    }

    /// `ply check` reads the links that a change leaves, so it can't see an
    /// entry that the change took away, and the agent that edits the file
    /// next gets a bundle without the doc. `ply diff` compares what the two
    /// sets of links do, so that tidying the file isn't reported: only a doc
    /// in force that loses a file that exists is.
    #[test]
    fn a_removed_or_narrowed_link_is_reported_only_when_a_doc_in_force_loses_a_file() {
        let repo = Repo::new("removed");
        repo.write("src/auth/session.swift", "func session() {}\n");
        repo.write("src/pay.swift", "func pay() {}\n");
        repo.write("docs/auth.md", "# Auth\n");
        repo.write("docs/notes.md", "# Notes\n");
        repo.write(
            "docs/rule.md",
            "---\nkind: spec\nauthority: binding\n---\n# Rule\n",
        );
        repo.write("docs/old.md", "---\nstatus: archived\n---\n# Old\n");
        let auth = entry("docs/auth.md", &["src/**"]);
        let rule = entry("docs/rule.md", &["src/auth/**"]);
        let old = entry("docs/old.md", &["src/**"]);
        let nothing = entry("docs/auth.md", &["lib/**"]);
        let base = Links::parse(&[auth.as_str(), &rule, &old, &nothing].join("\n")).unwrap();
        let removed = |head: &[&str]| -> Vec<(Option<String>, String)> {
            repo.links(&head.join("\n"));
            let found = removed_links(&repo.root, &base, &repo.graph());
            for d in &found {
                assert_eq!((d.code, d.severity), (LINK_REMOVED, Severity::Warning));
                assert_eq!((d.path.as_str(), d.line), (LINKS_PATH, 0));
                assert!(d
                    .help
                    .as_deref()
                    .unwrap()
                    .contains("`ply ack` doesn't clear this"));
            }
            found.into_iter().map(|d| (d.doc, d.message)).collect()
        };

        // Nothing is taken away: the same entries in another order, an
        // entry split in two, an entry for an archived doc, and one whose
        // code matched no file.
        assert!(removed(&[&nothing, &old, &rule, &auth]).is_empty());
        let split = [
            entry("docs/auth.md", &["src/auth/**"]),
            entry("docs/*.md", &["src/pay.swift"]),
        ];
        assert_eq!(removed(&[&split[0], &split[1], &rule]), []);

        let gone = removed(&[&rule]);
        assert_eq!(gone.len(), 1, "{gone:?}");
        assert_eq!(gone[0].0.as_deref(), Some("docs/auth"));
        assert_eq!(
            gone[0].1,
            "`.ply/links.toml` no longer links `docs/auth.md` to `src/auth/login.swift`, `src/auth/session.swift`, and `src/pay.swift`, as it did at the base"
        );

        let narrowed = removed(&[&entry("docs/auth.md", &["src/auth/**"]), &rule]);
        assert_eq!(narrowed.len(), 1, "{narrowed:?}");
        assert_eq!(
            narrowed[0].1,
            "`.ply/links.toml` no longer links `docs/auth.md` to `src/pay.swift`, as it did at the base"
        );

        // A binding doc is an item of its own, which names it.
        let unbound = removed(&[&auth]);
        assert_eq!(unbound.len(), 1, "{unbound:?}");
        assert_eq!(unbound[0].0.as_deref(), Some("docs/rule"));

        // One entry for many docs is one item, and a binding doc among
        // them still gets its own.
        let base = Links::parse(&entry("docs/*.md", &["src/**"])).unwrap();
        repo.write("src/refund.swift", "func refund() {}\n");
        repo.links("");
        let found = removed_links(&repo.root, &base, &repo.graph());
        let all: Vec<(Option<&str>, &str)> = (found.iter())
            .map(|d| (d.doc.as_deref(), d.message.as_str()))
            .collect();
        assert_eq!(all.len(), 2, "{all:?}");
        assert_eq!(all[0].0, Some("docs/rule"));
        assert_eq!(all[1].0, None);
        // A long list of files is cut with a count.
        assert_eq!(
            all[1].1,
            "`.ply/links.toml` no longer links 2 docs that match `docs/*.md` to `src/auth/login.swift`, `src/auth/session.swift`, `src/pay.swift`, and 1 more, as it did at the base"
        );
    }
}
