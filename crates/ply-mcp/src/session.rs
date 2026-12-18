//! The server loop: one JSON-RPC message per line on the input, one answer
//! per request on the output, and nothing else.
//!
//! The Model Context Protocol has two ways to open, and the server answers
//! both, as the revision of 2026-07-28 describes for a "dual-era" server:
//!
//! - **Stateless**: each request names its protocol version and the client's
//!   capabilities in `params._meta`. The server keeps nothing between two
//!   requests and never writes a request of its own.
//! - **Handshake**: the client sends `initialize` first, as the revisions up
//!   to 2025-11-25 require. What it declares there holds until the input
//!   ends, and the server may ask it for its roots.
//!
//! A message that the server can't read gets an error, and the session goes
//! on with the next line.

use std::collections::VecDeque;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::call::{Answer, Call, Queries};
use crate::framing::{read_line, Line, MAX_LINE_BYTES};
use crate::roots::{existing_folder, listed_folder, requested_root, root_uris};
use crate::tool_list;

/// The newest revision that opens with `initialize`.
const NEWEST_HANDSHAKE_VERSION: &str = "2025-11-25";

/// The protocol revisions that the server answers when each request names
/// its version in `_meta`.
pub const MODERN_VERSIONS: &[&str] = &["2026-07-28"];

/// The protocol revisions that the server answers after `initialize`.
/// Earlier ones let a client send a batch of requests on one line, which the
/// server doesn't read.
pub const LEGACY_VERSIONS: &[&str] = &[NEWEST_HANDSHAKE_VERSION, "2025-06-18"];

const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER_INFO_KEY: &str = "io.modelcontextprotocol/serverInfo";

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;
const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

/// The name of the server's one input request, in `inputRequests` and in the
/// client's `inputResponses`.
const ROOTS_INPUT: &str = "roots";

/// How long a client may keep the list of tools and the answer to
/// `server/discover`, in milliseconds. Neither changes while the server runs.
const CACHE_MS: u64 = 3_600_000;

/// The most messages that the server holds while it waits for the client's
/// roots. A client sends a few at most: it's waiting for the server too.
const MAX_WAITING: usize = 64;

const INSTRUCTIONS: &str = "Ply links this repository's docs to its code. `ply_context` returns the docs that are linked to the files you name, so call it before you edit them. `ply_search` finds sections by text even when no doc is linked. `ply_check` reports anchors that don't resolve and code that changed under a doc since the last acknowledgment. `ply_diff` reports the same for a branch, against a git base. The tools only read: they don't edit files, acknowledge drift, or write generated views.";

const NO_ROOTS: &str = "`root` can't be checked, because this client doesn't list its roots. Leave `root` out to use the repository that the server was started in.";
const OUTSIDE_ROOTS: &str = "`root` isn't a folder inside the roots that the client lists. Leave `root` out to use the repository that the server was started in.";

struct RpcError {
    code: i64,
    message: String,
    data: Option<Value>,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
}

/// What the server does with a request.
enum Reply {
    Result(Value),
    Error(RpcError),
    /// The client cancelled the request or closed the input, so it gets no
    /// answer.
    Nothing,
}

/// Where a call runs.
enum Rooted {
    /// In this folder.
    At(PathBuf),
    /// At this path, if a folder is there and the client lists it among its
    /// roots. The server looks only after the client answered. A missing
    /// folder then gets the answer of a folder outside the roots, after the
    /// same exchange, so a call can't find out which folders exist.
    IfListed(PathBuf),
    /// Nowhere: the text says why.
    Refused(String),
}

/// What the client said when the server asked for its roots.
enum Asked {
    Roots(Vec<String>),
    Refused(String),
    /// See [`Reply::Nothing`].
    Dropped,
}

/// What a client that opened with `initialize` declared.
struct Handshake {
    /// Whether the client lists its roots.
    roots: bool,
}

fn server_info() -> Value {
    json!({"name": "ply", "title": "Ply", "version": env!("CARGO_PKG_VERSION")})
}

fn supported_versions() -> Vec<&'static str> {
    MODERN_VERSIONS
        .iter()
        .chain(LEGACY_VERSIONS)
        .copied()
        .collect()
}

/// The id of a request, if it's one that JSON-RPC and MCP allow: a string or
/// an integer.
fn request_id(id: &Value) -> bool {
    id.is_string() || id.is_i64() || id.is_u64()
}

/// The tools, or the error for a request that asks for a page that the
/// server never offered. The list is one page.
fn tools(params: &Map<String, Value>) -> Result<Vec<Value>, RpcError> {
    match params.get("cursor") {
        None | Some(Value::Null) => Ok(tool_list()),
        Some(_) => Err(RpcError::new(INVALID_PARAMS, "Invalid cursor")),
    }
}

/// A tool's answer as the result of `tools/call`.
fn call_result(answer: Answer) -> Map<String, Value> {
    let content: Vec<Value> = (answer.blocks.into_iter())
        .map(|text| json!({"type": "text", "text": text}))
        .collect();
    let mut result = Map::new();
    result.insert("content".to_string(), content.into());
    result.insert("isError".to_string(), answer.is_error.into());
    result
}

/// A result of the stateless protocol: it names its type and the server.
fn modern(result_type: &str, mut result: Map<String, Value>) -> Reply {
    result.insert("resultType".to_string(), result_type.into());
    result.insert("_meta".to_string(), json!({SERVER_INFO_KEY: server_info()}));
    Reply::Result(Value::Object(result))
}

fn complete(result: Map<String, Value>) -> Reply {
    modern("complete", result)
}

/// The call that a `tools/call` request names.
///
/// # Errors
///
/// A request that isn't a call, or that names no tool of the server's, is a
/// protocol error. Arguments that the tool refuses are the inner error: the
/// model gets its text as the tool's answer and can correct the call.
fn parse_call(params: &Map<String, Value>) -> Result<Result<Call, String>, RpcError> {
    let invalid = |what: &str| {
        RpcError::new(
            INVALID_PARAMS,
            format!("Invalid params for tools/call: {what}"),
        )
    };
    let name = (params.get("name").and_then(Value::as_str))
        .ok_or_else(|| invalid("`name` must be a string"))?;
    let arguments = match params.get("arguments") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(arguments)) => arguments.clone(),
        Some(_) => return Err(invalid("`arguments` must be an object")),
    };
    Call::parse(name, arguments)
        .ok_or_else(|| RpcError::new(INVALID_PARAMS, format!("Unknown tool: {name}")))
}

/// Whether `message` is an answer: it names no method and holds a result or
/// an error. The server never answers one, whatever its `id` is. A reply to
/// an answer could start an exchange of errors that doesn't end, because the
/// other side may answer that reply too.
fn is_answer(message: &Value) -> bool {
    !message.get("method").is_some_and(Value::is_string)
        && (message.get("result").is_some() || message.get("error").is_some())
}

/// Whether `message` is one that [`Connection::handle`] does nothing with:
/// an answer that the server isn't waiting for, or a notification.
fn inert(message: &Value) -> bool {
    is_answer(message)
        || (message.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
            && message.get("method").is_some_and(Value::is_string)
            && message.get("id").is_none())
}

struct Connection<'a, Q, R, W> {
    /// The repository that the server was started in, as the file system
    /// resolves it.
    root: PathBuf,
    queries: &'a Q,
    input: R,
    output: W,
    /// Set by `initialize`.
    handshake: Option<Handshake>,
    /// How many requests the server has sent, for their ids.
    asked: u64,
    /// The messages that arrived while the server waited for the client's
    /// roots, in order.
    waiting: VecDeque<Value>,
}

/// Serves the tools for the repository at `root` until `input` ends.
///
/// `queries` answers each call. `input` and `output` are the client's end of
/// the standard streams, or anything else that carries one message per line.
///
/// # Errors
///
/// Returns the error of a read or a write that failed. A client that closes
/// its end while the server writes gives [`io::ErrorKind::BrokenPipe`].
pub fn serve(
    root: &Path,
    queries: &impl Queries,
    input: impl BufRead,
    output: impl Write,
) -> io::Result<()> {
    let mut connection = Connection {
        root: root.canonicalize().unwrap_or_else(|_| root.to_path_buf()),
        queries,
        input,
        output,
        handshake: None,
        asked: 0,
        waiting: VecDeque::new(),
    };
    loop {
        let message = match connection.waiting.pop_front() {
            Some(message) => message,
            None => match connection.read()? {
                Some(message) => message,
                None => return Ok(()),
            },
        };
        connection.handle(message)?;
    }
}

impl<Q: Queries, R: BufRead, W: Write> Connection<'_, Q, R, W> {
    fn send(&mut self, message: &Value) -> io::Result<()> {
        // `serde_json` escapes line breaks, so a message is one line.
        serde_json::to_writer(&mut self.output, message)?;
        self.output.write_all(b"\n")?;
        self.output.flush()
    }

    /// Sends an error. `id` is absent when the server couldn't read one.
    fn send_error(&mut self, id: Option<Value>, error: RpcError) -> io::Result<()> {
        let mut body = json!({"code": error.code, "message": error.message});
        if let (Some(data), Some(body)) = (error.data, body.as_object_mut()) {
            body.insert("data".to_string(), data);
        }
        let mut message = json!({"jsonrpc": "2.0", "error": body});
        if let (Some(id), Some(message)) = (id, message.as_object_mut()) {
            message.insert("id".to_string(), id);
        }
        self.send(&message)
    }

    /// The next message, or `None` when the input ended. A line that is too
    /// long, or that isn't JSON, gets its error here, and reading goes on:
    /// the server can't tell which request such a line was.
    fn read(&mut self) -> io::Result<Option<Value>> {
        loop {
            let error = match read_line(&mut self.input, MAX_LINE_BYTES)? {
                Line::Eof => return Ok(None),
                Line::TooLong => RpcError::new(
                    INVALID_REQUEST,
                    format!(
                        "a message can be {MAX_LINE_BYTES} bytes at most, and this one is longer"
                    ),
                ),
                Line::Text(line) if line.iter().all(u8::is_ascii_whitespace) => continue,
                Line::Text(line) => match serde_json::from_slice(&line) {
                    Ok(message) => return Ok(Some(message)),
                    Err(err) => RpcError::new(PARSE_ERROR, format!("the line isn't JSON: {err}")),
                },
            };
            self.send_error(None, error)?;
        }
    }

    fn handle(&mut self, message: Value) -> io::Result<()> {
        let invalid = |what: &str| RpcError::new(INVALID_REQUEST, what);
        // An answer to a request that the server isn't waiting on has no
        // one to go to.
        if is_answer(&message) {
            return Ok(());
        }
        let Value::Object(mut message) = message else {
            let what = "a message is one JSON object; a batch of them isn't read";
            return self.send_error(None, invalid(what));
        };
        let id = match message.remove("id") {
            Some(id) if request_id(&id) => Some(id),
            Some(_) => {
                return self.send_error(None, invalid("`id` must be a string or an integer"));
            }
            None => None,
        };
        if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return self.send_error(id, invalid("`jsonrpc` must be \"2.0\""));
        }
        let Some(Value::String(method)) = message.remove("method") else {
            return self.send_error(id, invalid("a message needs a `method`"));
        };
        // A notification gets no answer, and the server acts on none of
        // them: it holds nothing that `notifications/cancelled` or
        // `notifications/roots/list_changed` could change.
        let Some(id) = id else { return Ok(()) };
        let params = match message.remove("params") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(params)) => params,
            Some(_) => {
                let error = RpcError::new(INVALID_PARAMS, "`params` must be an object");
                return self.send_error(Some(id), error);
            }
        };
        match self.request(&id, &method, &params)? {
            Reply::Result(result) => {
                self.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}))
            }
            Reply::Error(error) => self.send_error(Some(id), error),
            Reply::Nothing => Ok(()),
        }
    }

    /// Answers one request. A version in `_meta` makes it a stateless
    /// request, whatever came before it on the connection.
    fn request(
        &mut self,
        id: &Value,
        method: &str,
        params: &Map<String, Value>,
    ) -> io::Result<Reply> {
        let meta = params.get("_meta").and_then(Value::as_object);
        if let Some((meta, version)) = meta.and_then(|m| Some((m, m.get(VERSION_KEY)?))) {
            return Ok(self.stateless(method, params, meta, version));
        }
        Ok(match method {
            "initialize" => self.initialize(params),
            "ping" => Reply::Result(json!({})),
            _ if self.handshake.is_none() => Reply::Error(RpcError {
                code: INVALID_PARAMS,
                message: format!(
                    "the request names no protocol version: send `initialize` first, or put `{VERSION_KEY}` in `_meta`"
                ),
                data: Some(json!({"supported": supported_versions()})),
            }),
            "tools/list" => match tools(params) {
                Ok(tools) => Reply::Result(json!({"tools": tools})),
                Err(error) => Reply::Error(error),
            },
            "tools/call" => return self.call_after_handshake(id, params),
            _ => Reply::Error(RpcError::new(
                METHOD_NOT_FOUND,
                format!("Method not found: {method}"),
            )),
        })
    }

    fn initialize(&mut self, params: &Map<String, Value>) -> Reply {
        let Some(requested) = params.get("protocolVersion").and_then(Value::as_str) else {
            let what = "`initialize` needs `protocolVersion`, a string";
            return Reply::Error(RpcError::new(INVALID_PARAMS, what));
        };
        // A client that asks for another revision gets the newest one that
        // the server has, and decides whether to go on.
        let version = (LEGACY_VERSIONS.iter().copied())
            .find(|version| *version == requested)
            .unwrap_or(NEWEST_HANDSHAKE_VERSION);
        let roots = (params.get("capabilities"))
            .and_then(|capabilities| capabilities.get("roots"))
            .is_some_and(Value::is_object);
        self.handshake = Some(Handshake { roots });
        Reply::Result(json!({
            "protocolVersion": version,
            "capabilities": {"tools": {}},
            "serverInfo": server_info(),
            "instructions": INSTRUCTIONS,
        }))
    }

    fn stateless(
        &mut self,
        method: &str,
        params: &Map<String, Value>,
        meta: &Map<String, Value>,
        version: &Value,
    ) -> Reply {
        let invalid = |what: String| Reply::Error(RpcError::new(INVALID_PARAMS, what));
        let Some(version) = version.as_str() else {
            return invalid(format!("`{VERSION_KEY}` must be a string"));
        };
        if LEGACY_VERSIONS.contains(&version) {
            return invalid(format!(
                "protocol version {version} opens with `initialize` and names no version in `_meta`"
            ));
        }
        if !MODERN_VERSIONS.contains(&version) {
            return Reply::Error(RpcError {
                code: UNSUPPORTED_PROTOCOL_VERSION,
                message: "Unsupported protocol version".to_string(),
                data: Some(json!({"supported": supported_versions(), "requested": version})),
            });
        }
        // The client states its capabilities with each request, and the
        // server reads them from this one alone.
        let Some(capabilities) = meta.get(CAPABILITIES_KEY).and_then(Value::as_object) else {
            return invalid(format!("`_meta` needs `{CAPABILITIES_KEY}`, an object"));
        };
        match method {
            "server/discover" => {
                let mut result = Map::new();
                result.insert("supportedVersions".to_string(), supported_versions().into());
                result.insert("capabilities".to_string(), json!({"tools": {}}));
                result.insert("instructions".to_string(), INSTRUCTIONS.into());
                result.insert("ttlMs".to_string(), CACHE_MS.into());
                result.insert("cacheScope".to_string(), "public".into());
                complete(result)
            }
            "tools/list" => match tools(params) {
                Ok(tools) => {
                    let mut result = Map::new();
                    result.insert("tools".to_string(), tools.into());
                    result.insert("ttlMs".to_string(), CACHE_MS.into());
                    result.insert("cacheScope".to_string(), "public".into());
                    complete(result)
                }
                Err(error) => Reply::Error(error),
            },
            "tools/call" => self.stateless_call(params, capabilities),
            _ => Reply::Error(RpcError::new(
                METHOD_NOT_FOUND,
                format!("Method not found: {method}"),
            )),
        }
    }

    /// Where `call` runs, as far as the server can tell without the client.
    /// The repository that the server was started in needs no check: the
    /// user who set up the server chose it.
    fn locate(&self, call: &Call) -> Rooted {
        let Some(text) = call.root() else {
            return Rooted::At(self.root.clone());
        };
        match requested_root(text) {
            Ok(path) if existing_folder(&path).as_ref() == Some(&self.root) => {
                Rooted::At(self.root.clone())
            }
            Ok(path) => Rooted::IfListed(path),
            Err(refusal) => Rooted::Refused(refusal),
        }
    }

    /// A stateless `tools/call`. The server can't ask the client anything
    /// on this connection, so a call that needs the client's roots is
    /// answered with a request for them, and the client calls again with
    /// its roots in `inputResponses`.
    fn stateless_call(
        &mut self,
        params: &Map<String, Value>,
        capabilities: &Map<String, Value>,
    ) -> Reply {
        let call = match parse_call(params) {
            Ok(Ok(call)) => call,
            Ok(Err(refusal)) => return complete(call_result(Answer::error(refusal))),
            Err(error) => return Reply::Error(error),
        };
        let root = match self.locate(&call) {
            Rooted::At(root) => root,
            Rooted::Refused(refusal) => return complete(call_result(Answer::error(refusal))),
            Rooted::IfListed(path) => {
                if !capabilities.get("roots").is_some_and(Value::is_object) {
                    return complete(call_result(Answer::error(NO_ROOTS)));
                }
                let listed =
                    (params.get("inputResponses")).and_then(|responses| responses.get(ROOTS_INPUT));
                let Some(listed) = listed else {
                    let mut result = Map::new();
                    let requests = json!({ROOTS_INPUT: {"method": "roots/list"}});
                    result.insert("inputRequests".to_string(), requests);
                    return modern("input_required", result);
                };
                match root_uris(listed).map(|uris| listed_folder(&path, &uris)) {
                    Ok(Some(root)) => root,
                    Ok(None) => return complete(call_result(Answer::error(OUTSIDE_ROOTS))),
                    Err(what) => return Reply::Error(RpcError::new(INVALID_PARAMS, what)),
                }
            }
        };
        complete(call_result(call.run(self.queries, &root)))
    }

    /// A `tools/call` from a client that opened with `initialize`.
    fn call_after_handshake(
        &mut self,
        id: &Value,
        params: &Map<String, Value>,
    ) -> io::Result<Reply> {
        let result = |answer| Ok(Reply::Result(Value::Object(call_result(answer))));
        let call = match parse_call(params) {
            Ok(Ok(call)) => call,
            Ok(Err(refusal)) => return result(Answer::error(refusal)),
            Err(error) => return Ok(Reply::Error(error)),
        };
        let root = match self.locate(&call) {
            Rooted::At(root) => root,
            Rooted::Refused(refusal) => return result(Answer::error(refusal)),
            Rooted::IfListed(path) => {
                if !self.handshake.as_ref().is_some_and(|client| client.roots) {
                    return result(Answer::error(NO_ROOTS));
                }
                match self.ask_for_roots(id)? {
                    Asked::Roots(uris) => match listed_folder(&path, &uris) {
                        Some(root) => root,
                        None => return result(Answer::error(OUTSIDE_ROOTS)),
                    },
                    Asked::Refused(why) => {
                        return result(Answer::error(format!(
                            "`root` can't be checked, because the client didn't list its roots ({why}). Leave `root` out to use the repository that the server was started in."
                        )));
                    }
                    Asked::Dropped => return Ok(Reply::Nothing),
                }
            }
        };
        result(call.run(self.queries, &root))
    }

    /// Sends `roots/list` and reads until the client answers it. `call` is
    /// the id of the request that needs the roots.
    ///
    /// The server reads one line at a time, so it can't stop waiting after
    /// a time. The wait ends when the client answers, cancels `call`, or
    /// closes the input. Other messages that arrive wait their turn.
    fn ask_for_roots(&mut self, call: &Value) -> io::Result<Asked> {
        self.asked += 1;
        let id = format!("ply-{}", self.asked);
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": "roots/list"}))?;
        loop {
            let Some(message) = self.read()? else {
                return Ok(Asked::Dropped);
            };
            let method = message.get("method").and_then(Value::as_str);
            if method.is_none() && message.get("id").and_then(Value::as_str) == Some(&id) {
                return Ok(match message.get("result") {
                    Some(listed) => match root_uris(listed) {
                        Ok(uris) => Asked::Roots(uris),
                        Err(what) => Asked::Refused(what),
                    },
                    None => Asked::Refused(
                        (message.pointer("/error/message").and_then(Value::as_str))
                            .unwrap_or("no result")
                            .to_string(),
                    ),
                });
            }
            if method == Some("notifications/cancelled")
                && message.pointer("/params/requestId") == Some(call)
            {
                return Ok(Asked::Dropped);
            }
            if inert(&message) {
                // It would get no answer in its turn, so it takes no place.
            } else if self.waiting.len() < MAX_WAITING {
                self.waiting.push_back(message);
            } else if let (Some(_), Some(id)) = (method, message.get("id")) {
                // Dropping a request without a word would leave the client
                // waiting for an answer that never comes.
                let error = RpcError::new(
                    INTERNAL_ERROR,
                    "the server is waiting for the client's roots and holds no more requests",
                );
                let id = request_id(id).then(|| id.clone());
                self.send_error(id, error)?;
            }
        }
    }
}
