//! Drives the server as a client does, over an input and an output held in
//! memory, with queries that return fixed answers and record their calls.
//! `crates/ply-cli/tests/mcp_stdio.rs` runs the real binary on a repository.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use ply_core::query::{leave_out_seen, CheckOutput, CheckView, DiffOutput, DiffView, Page};
use ply_core::search::{Search, SearchOutput};
use ply_core::{
    Authority, CompiledContext, ContextSlice, Coverage, Diagnostic, DocKind, DocStatus, Evidence,
    FailOn, LockDiff, PrReport, PrReportCounts, Report, Severity, UnacknowledgedItem,
};
use serde_json::{json, Value};

use super::*;
use crate::args::{CheckArgs, ContextArgs, DiffArgs, SearchArgs};
use crate::call::Call;

const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const RULE: &str =
    "# Fee\n\nThe fee is flat. A refund returns it in full, and nothing else changes it.";

fn bundle() -> CompiledContext {
    let slice = ContextSlice {
        doc_id: "inv/fee".to_string(),
        path: "docs/fee.md".to_string(),
        title: "Fee".to_string(),
        kind: DocKind::Invariant,
        status: DocStatus::Active,
        current: true,
        authority: Authority::Binding,
        editable_by_agent: false,
        evidence: Evidence::Anchored,
        reason: String::new(),
        relevance: Vec::new(),
        approx_tokens: RULE.len() / 4,
        body: RULE.to_string(),
        partial: false,
        doc_tokens: RULE.len() / 4,
        sections: Vec::new(),
        dropped_sections: Vec::new(),
    };
    CompiledContext {
        target_paths: vec!["src/fee.rs".to_string()],
        token_budget: 6000,
        tokens_used: 40,
        over_budget: false,
        naive_repo_doc_tokens: 40,
        pruned_inactive_docs: 0,
        excluded_docs: 0,
        selected_change: None,
        coverage: Coverage {
            targets: Vec::new(),
            current_docs: 1,
            unlinked_docs: 0,
        },
        slices: vec![slice],
        omitted: Vec::new(),
    }
}

fn report() -> Report {
    let diagnostic = |severity, code: &'static str| Diagnostic {
        severity,
        code,
        message: format!("{code} happened"),
        path: "docs/fee.md".to_string(),
        line: 3,
        help: None,
        doc: Some("inv/fee".to_string()),
        anchor: Some("sym:fee".to_string()),
    };
    Report {
        diagnostics: vec![
            diagnostic(Severity::Warning, "W_HASH_RULES_CHANGED"),
            diagnostic(Severity::Warning, "W_HASH_RULES_CHANGED"),
            diagnostic(Severity::Warning, "W_BODY_DRIFT"),
            diagnostic(Severity::Note, "N_UNVERIFIED_ANCHOR"),
        ],
        verified_anchors: 4,
        ..Report::default()
    }
}

fn pr_report(base: &str) -> PrReport {
    let item = |severity, code: &'static str| UnacknowledgedItem {
        severity,
        code,
        doc: Some("inv/fee".to_string()),
        is_binding: true,
        anchor: Some("sym:fee".to_string()),
        path: "docs/fee.md".to_string(),
        line: 3,
        message: format!("{code} happened"),
        help: None,
    };
    PrReport {
        base: base.to_string(),
        counts: PrReportCounts {
            unacknowledged: 2,
            ..PrReportCounts::default()
        },
        unacknowledged: vec![
            item(Severity::Warning, "W_BODY_DRIFT"),
            item(Severity::Error, "E_SIGNATURE_DRIFT"),
        ],
        acknowledged: LockDiff::default(),
        binding_added: Vec::new(),
        binding_removed: Vec::new(),
        binding_evidence: BTreeMap::new(),
        evidence: Vec::new(),
        rule_edits: Vec::new(),
        retired: Vec::new(),
        retired_unknown: None,
        changed_files: None,
    }
}

/// Answers each query with a fixed value and records the call.
#[derive(Default)]
struct Stub {
    calls: RefCell<Vec<String>>,
}

impl Stub {
    fn record(&self, root: &Path, call: String) {
        let folder = root.file_name().unwrap_or_default().to_string_lossy();
        self.calls.borrow_mut().push(format!("{folder}: {call}"));
    }

    fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }
}

impl Queries for Stub {
    fn context(
        &self,
        root: &Path,
        paths: &[String],
        budget: Option<usize>,
        change: Option<&str>,
    ) -> Result<CompiledContext> {
        self.record(root, format!("context {paths:?} {budget:?} {change:?}"));
        if paths.iter().any(|path| path == "/etc/passwd") {
            bail!(
                "`--for /etc/passwd` is outside the repository; pass a path inside the repository"
            );
        }
        Ok(bundle())
    }

    fn search(
        &self,
        root: &Path,
        query: &Search,
        path: Option<&str>,
        change: Option<&str>,
    ) -> Result<SearchOutput> {
        self.record(root, format!("search {} {path:?} {change:?}", query.query));
        query.run(root, &ply_core::PlyConfig::default(), &[], None)
    }

    fn check(&self, root: &Path, strict: bool) -> Result<CheckOutput> {
        self.record(root, format!("check strict={strict}"));
        Ok(CheckOutput::new(report(), strict))
    }

    fn diff(
        &self,
        root: &Path,
        base: &str,
        fail_on: FailOn,
        include_evidence: bool,
    ) -> Result<DiffOutput> {
        self.record(
            root,
            format!("diff {base} {fail_on:?} evidence={include_evidence}"),
        );
        Ok(DiffOutput::new(pr_report(base), fail_on))
    }
}

/// A folder to serve, and folders beside it for `root` arguments.
struct Folders {
    top: PathBuf,
}

impl Folders {
    fn new(name: &str) -> Self {
        let top = std::env::temp_dir().join(format!("ply-mcp-{name}-{}", std::process::id()));
        if top.exists() {
            fs::remove_dir_all(&top).unwrap();
        }
        for folder in ["served", "listed/inner", "unlisted"] {
            fs::create_dir_all(top.join(folder)).unwrap();
        }
        Self {
            top: top.canonicalize().unwrap(),
        }
    }

    fn path(&self, folder: &str) -> String {
        self.top.join(folder).to_string_lossy().into_owned()
    }

    fn uri(&self, folder: &str) -> String {
        format!("file://{}", self.path(folder))
    }
}

impl Drop for Folders {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.top);
    }
}

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

/// A request of the stateless protocol: `params` with the version and the
/// client's capabilities in `_meta`.
fn stateless(id: u64, method: &str, mut params: Value, capabilities: Value) -> Value {
    params["_meta"] = json!({VERSION_KEY: "2026-07-28", CAPABILITIES_KEY: capabilities});
    request(id, method, params)
}

fn call(tool: &str, arguments: Value) -> Value {
    json!({"name": tool, "arguments": arguments})
}

fn initialize(capabilities: Value) -> Value {
    let params = json!({
        "protocolVersion": "2025-11-25",
        "capabilities": capabilities,
        "clientInfo": {"name": "test", "version": "0"},
    });
    request(0, "initialize", params)
}

/// Sends `lines` to a server for `root` and returns what it writes.
fn talk_lines(root: &Path, stub: &Stub, lines: &[String]) -> Vec<Value> {
    let input = lines.join("\n") + "\n";
    let mut output = Vec::new();
    serve(root, stub, input.as_bytes(), &mut output).unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(output.is_empty() || output.ends_with('\n'), "{output:?}");
    (output.lines())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn talk(root: &Path, stub: &Stub, messages: &[Value]) -> Vec<Value> {
    let lines: Vec<String> = messages.iter().map(Value::to_string).collect();
    talk_lines(root, stub, &lines)
}

/// The answer to request `id`.
fn answer(output: &[Value], id: u64) -> &Value {
    let mut found = output.iter().filter(|message| message["id"] == id);
    let answer = found
        .next()
        .unwrap_or_else(|| panic!("no answer to {id}: {output:?}"));
    assert!(found.next().is_none(), "two answers to {id}: {output:?}");
    answer
}

/// The text blocks of a tool's result, and whether the tool failed.
fn blocks(answer: &Value) -> (Vec<&str>, bool) {
    let result = &answer["result"];
    let content = result["content"]
        .as_array()
        .unwrap_or_else(|| panic!("{answer}"));
    let texts = (content.iter())
        .map(|block| {
            assert_eq!(block["type"], "text");
            block["text"].as_str().unwrap()
        })
        .collect();
    (texts, result["isError"].as_bool().unwrap())
}

fn first_json(answer: &Value) -> Value {
    serde_json::from_str(blocks(answer).0[0]).unwrap()
}

fn here() -> PathBuf {
    std::env::temp_dir()
}

/// The server offers the tools whose queries exist. A client
/// that lists a tool tells the model to call it, and a call that can only
/// fail costs the model a turn. No tool acknowledges drift or writes a view,
/// because an agent must not accept its own changes.
#[test]
fn the_manifest_offers_only_tools_that_the_server_answers() {
    let tools = advertised_tools();
    let names: Vec<&str> = tools.iter().map(|tool| tool.name).collect();
    assert_eq!(
        names,
        ["ply_context", "ply_check", "ply_diff", "ply_search"]
    );

    let stub = Stub::default();
    let folders = Folders::new("manifest");
    let served = folders.top.join("served");
    let mut messages = vec![initialize(json!({}))];
    for (id, tool) in (1..).zip(&tools) {
        let arguments = match tool.name {
            "ply_context" => json!({"paths": ["src/fee.rs"]}),
            "ply_diff" => json!({"base": "main"}),
            "ply_search" => json!({"query":"fee"}),
            _ => json!({}),
        };
        messages.push(request(id, "tools/call", call(tool.name, arguments)));
    }
    messages.push(request(9, "tools/list", json!({})));
    let output = talk(&served, &stub, &messages);
    for id in 1..=tools.len() as u64 {
        let (_, failed) = blocks(answer(&output, id));
        assert!(!failed, "{output:?}");
    }
    assert_eq!(stub.calls().len(), tools.len());

    let listed = answer(&output, 9)["result"]["tools"].as_array().unwrap();
    let listed_names: Vec<&str> = listed.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(listed_names, names);
    for tool in listed {
        assert_eq!(tool["annotations"]["readOnlyHint"], true, "{tool}");
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
    }
}

/// A schema tells the model what a call does when it leaves an argument
/// out. If the server applied another default, the model would read a page
/// of 100 as the whole list, or pay for evidence that it didn't ask for.
#[test]
fn the_schemas_state_the_defaults_that_the_server_applies() {
    let applied = |tool: &str| -> Value {
        match tool {
            "ply_context" => {
                let args: ContextArgs = serde_json::from_value(json!({"paths": ["a"]})).unwrap();
                serde_json::to_value(args).unwrap()
            }
            "ply_search" => {
                let args: SearchArgs = serde_json::from_value(json!({"query": "fee"})).unwrap();
                serde_json::to_value(args).unwrap()
            }
            "ply_check" => {
                let args: CheckArgs = serde_json::from_value(json!({})).unwrap();
                serde_json::to_value(args).unwrap()
            }
            _ => {
                let args: DiffArgs = serde_json::from_value(json!({"base": "main"})).unwrap();
                serde_json::to_value(args).unwrap()
            }
        }
    };
    let mut defaults = 0;
    for tool in advertised_tools() {
        let applied = applied(tool.name);
        let applied = applied.as_object().unwrap();
        let properties = tool.input_schema["properties"].as_object().unwrap();
        let stated: Vec<&String> = properties.keys().collect();
        let read: Vec<&String> = applied.keys().collect();
        assert_eq!(
            stated, read,
            "{}: the schema and the arguments differ",
            tool.name
        );
        assert_eq!(tool.input_schema["additionalProperties"], false);
        for (name, schema) in properties {
            if let Some(default) = schema.get("default") {
                assert_eq!(&applied[name], default, "{}.{name}", tool.name);
                defaults += 1;
            } else {
                let unset = &applied[name];
                assert!(
                    unset.is_null()
                        || unset == &json!(["a"])
                        || unset == "main"
                        || unset == "fee"
                        || unset == &json!([]),
                    "{}.{name} has a default that the schema doesn't state: {unset}",
                    tool.name
                );
            }
        }
    }
    // The compact defaults: one diagnostic for one cause, no evidence, a
    // page of 100, and the Markdown bundle.
    assert_eq!(defaults, 12);
    let schema = |tool: usize, name: &str| {
        advertised_tools()[tool].input_schema["properties"][name]["default"].clone()
    };
    assert_eq!(schema(0, "format"), "markdown");
    assert_eq!(schema(1, "collapsed"), true);
    assert_eq!(schema(1, "limit"), 100);
    assert_eq!(schema(2, "include_evidence"), false);
    assert_eq!(schema(2, "fail_on"), "none");
}

/// A client that opens with `initialize` gets the revision that it asked
/// for when the server has it, and otherwise the newest one that the server
/// has, as the specification requires. Answering an unknown revision with
/// the same string would promise behavior that the server doesn't have.
#[test]
fn the_handshake_answers_with_a_revision_that_the_server_has() {
    let negotiated = |requested: &str| {
        let params = json!({"protocolVersion": requested, "capabilities": {}});
        let output = talk(
            &here(),
            &Stub::default(),
            &[request(1, "initialize", params)],
        );
        let result = answer(&output, 1)["result"].clone();
        assert_eq!(result["capabilities"], json!({"tools": {}}));
        assert_eq!(result["serverInfo"]["name"], "ply");
        assert!(result["serverInfo"]["version"].is_string());
        result["protocolVersion"].as_str().unwrap().to_string()
    };
    assert_eq!(negotiated("2025-11-25"), "2025-11-25");
    assert_eq!(negotiated("2025-06-18"), "2025-06-18");
    assert_eq!(negotiated("2024-11-05"), "2025-11-25");
    assert_eq!(negotiated("2026-07-28"), "2025-11-25");
    assert_eq!(LEGACY_VERSIONS, ["2025-11-25", "2025-06-18"]);

    let output = talk(
        &here(),
        &Stub::default(),
        &[request(1, "initialize", json!({}))],
    );
    assert_eq!(answer(&output, 1)["error"]["code"], -32602);
}

/// After the handshake the server answers in the older shapes: no
/// `resultType`, and `ping` works. Notifications get no answer, so the
/// output holds one line for each request and nothing else.
#[test]
fn a_handshake_session_lists_and_calls_tools_in_the_older_shapes() {
    let stub = Stub::default();
    let output = talk(
        &here(),
        &stub,
        &[
            initialize(json!({})),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            request(1, "ping", json!({})),
            request(2, "tools/list", json!({})),
            request(3, "tools/call", call("ply_check", json!({"strict": true}))),
            json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 3}}),
            request(4, "resources/list", json!({})),
            request(5, "tools/list", json!({"cursor": "next"})),
        ],
    );
    assert_eq!(output.len(), 6, "{output:?}");
    assert_eq!(answer(&output, 1)["result"], json!({}));
    let listed = &answer(&output, 2)["result"];
    assert_eq!(listed["tools"].as_array().unwrap().len(), 4);
    assert!(listed.get("resultType").is_none() && listed.get("_meta").is_none());
    let called = &answer(&output, 3)["result"];
    assert_eq!(called["isError"], false);
    assert!(called.get("resultType").is_none(), "{called}");
    assert_eq!(answer(&output, 4)["error"]["code"], -32601);
    assert_eq!(answer(&output, 5)["error"]["code"], -32602);
    assert!(output.iter().all(|message| message.get("method").is_none()));
    assert_eq!(
        stub.calls(),
        ["tmp: check strict=true"].map(|c| c.replace("tmp", &folder_name(&here())))
    );
}

fn folder_name(path: &Path) -> String {
    path.canonicalize()
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

/// A request that names no version, before any handshake, could be either
/// protocol. The server refuses it and says how to open, so that a client
/// built for one protocol fails at once and doesn't get answers in a shape
/// that it can't read. `ping` is the one request that the older protocol
/// allows before the handshake.
#[test]
fn a_request_with_no_version_and_no_handshake_is_refused() {
    let stub = Stub::default();
    let output = talk(
        &here(),
        &stub,
        &[
            request(1, "tools/list", json!({})),
            request(2, "tools/call", call("ply_check", json!({}))),
            request(3, "ping", json!({})),
        ],
    );
    for id in [1, 2] {
        let error = &answer(&output, id)["error"];
        assert_eq!(error["code"], -32602, "{output:?}");
        assert_eq!(
            error["data"]["supported"],
            json!(["2026-07-28", "2025-11-25", "2025-06-18"])
        );
        assert!(error["message"].as_str().unwrap().contains("initialize"));
    }
    assert_eq!(answer(&output, 3)["result"], json!({}));
    assert!(stub.calls().is_empty());
}

/// The current revision has no handshake: a client names its version in
/// each request and may start with any of them. The server must answer
/// without `initialize`, mark each result with its type, and never write a
/// request of its own, which that revision forbids on this transport.
#[test]
fn a_stateless_client_needs_no_handshake() {
    let stub = Stub::default();
    let none = || json!({});
    let output = talk(
        &here(),
        &stub,
        &[
            stateless(1, "server/discover", json!({}), none()),
            stateless(2, "tools/list", json!({}), none()),
            stateless(
                3,
                "tools/call",
                call("ply_diff", json!({"base": "main"})),
                none(),
            ),
            stateless(4, "ping", json!({}), none()),
            stateless(
                5,
                "initialize",
                json!({"protocolVersion": "2026-07-28"}),
                none(),
            ),
        ],
    );
    assert_eq!(output.len(), 5);
    let discovered = &answer(&output, 1)["result"];
    assert_eq!(discovered["resultType"], "complete");
    assert_eq!(
        discovered["supportedVersions"],
        json!(["2026-07-28", "2025-11-25", "2025-06-18"])
    );
    assert_eq!(discovered["capabilities"], json!({"tools": {}}));
    assert_eq!(discovered["cacheScope"], "public");
    assert!(discovered["ttlMs"].is_u64());
    assert_eq!(MODERN_VERSIONS, ["2026-07-28"]);

    let listed = &answer(&output, 2)["result"];
    assert_eq!(listed["resultType"], "complete");
    assert_eq!(listed["tools"].as_array().unwrap().len(), 4);
    assert_eq!(listed["cacheScope"], "public");
    assert!(listed["ttlMs"].is_u64());

    let called = &answer(&output, 3)["result"];
    assert_eq!(called["resultType"], "complete");
    assert_eq!(called["isError"], false);
    for id in 1..=3 {
        let info = &answer(&output, id)["result"]["_meta"]["io.modelcontextprotocol/serverInfo"];
        assert_eq!(info["name"], "ply", "{output:?}");
    }
    // The stateless protocol has neither method.
    assert_eq!(answer(&output, 4)["error"]["code"], -32601);
    assert_eq!(answer(&output, 5)["error"]["code"], -32601);
    assert!(output.iter().all(|message| message.get("method").is_none()));
    assert_eq!(stub.calls().len(), 1);
}

/// A stateless request must carry its version and the client's
/// capabilities. The server refuses one that doesn't, and tells a client
/// that asks for a revision that it doesn't have which ones it has, so the
/// client can retry and doesn't fall back to the handshake.
#[test]
fn a_stateless_request_names_a_version_that_the_server_has() {
    let with_meta = |id, meta: Value| request(id, "tools/list", json!({"_meta": meta}));
    let output = talk(
        &here(),
        &Stub::default(),
        &[
            with_meta(1, json!({VERSION_KEY: "2027-01-01", CAPABILITIES_KEY: {}})),
            with_meta(2, json!({VERSION_KEY: "2026-07-28"})),
            with_meta(3, json!({VERSION_KEY: "2025-11-25", CAPABILITIES_KEY: {}})),
            with_meta(4, json!({VERSION_KEY: 20260728, CAPABILITIES_KEY: {}})),
            with_meta(5, json!({VERSION_KEY: "2026-07-28", CAPABILITIES_KEY: {}})),
        ],
    );
    let unsupported = &answer(&output, 1)["error"];
    assert_eq!(unsupported["code"], -32022);
    assert_eq!(unsupported["data"]["requested"], "2027-01-01");
    assert_eq!(
        unsupported["data"]["supported"],
        json!(["2026-07-28", "2025-11-25", "2025-06-18"])
    );
    for id in [2, 3, 4] {
        assert_eq!(answer(&output, id)["error"]["code"], -32602, "{output:?}");
    }
    assert!(answer(&output, 5)["result"]["tools"].is_array());
}

/// Whatever reaches the server's input, the session goes on. A line that
/// isn't JSON and a line over the limit each get an error with no id,
/// because the server can't tell which request they were, and the request
/// after them is answered. Without the limit, one line could take all of the
/// machine's memory. Without the error, the client would wait for an answer
/// that never comes.
#[test]
fn a_malformed_line_and_an_oversized_line_get_an_error_and_the_session_goes_on() {
    let stub = Stub::default();
    let padding = "x".repeat(MAX_LINE_BYTES);
    let oversized = request(7, "ping", json!({"padding": padding})).to_string();
    assert!(oversized.len() > MAX_LINE_BYTES);
    let lines = [
        initialize(json!({})).to_string(),
        "{\"jsonrpc\": \"2.0\", \"id\": 1, \"method\": \"ping\"".to_string(),
        request(2, "ping", json!({})).to_string(),
        oversized,
        request(3, "tools/call", call("ply_check", json!({}))).to_string(),
        String::new(),
        "  ".to_string(),
        request(4, "ping", json!({})).to_string(),
    ];
    let output = talk_lines(&here(), &stub, &lines);
    assert_eq!(output.len(), 6, "{output:?}");
    let errors: Vec<&Value> = output.iter().filter(|m| m.get("id").is_none()).collect();
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[0]["error"]["code"], -32700);
    assert_eq!(errors[1]["error"]["code"], -32600);
    assert!(errors[1]["error"]["message"]
        .as_str()
        .unwrap()
        .contains("1048576"));
    // The order shows that each error came where its line was.
    let order: Vec<Value> = output
        .iter()
        .map(|m| m.get("id").cloned().unwrap_or(Value::Null))
        .collect();
    assert_eq!(
        order,
        [
            json!(0),
            Value::Null,
            json!(2),
            Value::Null,
            json!(3),
            json!(4)
        ]
    );
    assert!(!blocks(answer(&output, 3)).1);

    // A line of exactly the limit is read.
    let frame = request(8, "ping", json!({"padding": ""})).to_string().len();
    let exact = request(
        8,
        "ping",
        json!({"padding": "x".repeat(MAX_LINE_BYTES - frame)}),
    )
    .to_string();
    assert_eq!(exact.len(), MAX_LINE_BYTES);
    let output = talk_lines(&here(), &stub, &[exact]);
    assert_eq!(answer(&output, 8)["result"], json!({}));
}

/// A message that is JSON and isn't a request gets the error that names
/// what is wrong, with the request's id when the server can read one. A
/// batch isn't read: the revisions that the server speaks have none. A
/// notification gets no answer. Neither does an answer that nobody asked
/// for, whatever its `id` is: a client that can't place one of the server's
/// errors may answer it with an error of its own, and if the server answered
/// that, the two would trade errors without end.
#[test]
fn a_message_that_is_not_a_request_is_refused_or_ignored() {
    let output = talk(
        &here(),
        &Stub::default(),
        &[
            json!([request(1, "ping", json!({}))]),
            json!("ping"),
            json!({"jsonrpc": "2.0", "id": null, "method": "ping"}),
            json!({"jsonrpc": "2.0", "id": 1.5, "method": "ping"}),
            json!({"jsonrpc": "1.0", "id": 2, "method": "ping"}),
            json!({"jsonrpc": "2.0", "id": 3}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "ping", "params": [1]}),
            json!({"jsonrpc": "2.0", "id": "ply-9", "result": {"roots": []}}),
            json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "x"}}),
            json!({"jsonrpc": "2.0", "error": {"code": -32600, "message": "x"}}),
            json!({"id": 1.5, "result": {}}),
            json!({"jsonrpc": "2.0", "method": "notifications/unknown"}),
            json!({"jsonrpc": "2.0", "id": "last", "method": "ping"}),
        ],
    );
    assert_eq!(output.len(), 8, "{output:?}");
    let code = |at: usize| output[at]["error"]["code"].clone();
    for at in 0..4 {
        assert_eq!(code(at), -32600, "{output:?}");
        assert!(output[at].get("id").is_none(), "{output:?}");
    }
    assert_eq!((code(4), &output[4]["id"]), (json!(-32600), &json!(2)));
    assert_eq!((code(5), &output[5]["id"]), (json!(-32600), &json!(3)));
    assert_eq!((code(6), &output[6]["id"]), (json!(-32602), &json!(4)));
    assert_eq!(
        output[7],
        json!({"jsonrpc": "2.0", "id": "last", "result": {}})
    );
}

/// Some clients send `null` for every optional argument that the model left
/// out. If the server refused `null`, each call from such a client would
/// fail, and the model couldn't correct an argument that it never wrote. A
/// required argument that is `null` is still missing.
#[test]
fn a_null_argument_reads_as_one_that_is_left_out() {
    let mut optional = 0;
    for tool in advertised_tools() {
        let required = match tool.name {
            "ply_context" => json!({"paths": ["a"]}),
            "ply_diff" => json!({"base": "main"}),
            "ply_search" => json!({"query":"fee"}),
            _ => json!({}),
        };
        let required = required.as_object().unwrap().clone();
        let mut filled = required.clone();
        for name in tool.input_schema["properties"].as_object().unwrap().keys() {
            if !required.contains_key(name) {
                filled.insert(name.clone(), Value::Null);
                optional += 1;
            }
        }
        let plain = Call::parse(tool.name, required).unwrap();
        assert!(plain.is_ok(), "{plain:?}");
        assert_eq!(
            Call::parse(tool.name, filled).unwrap(),
            plain,
            "{}",
            tool.name
        );
    }
    assert_eq!(optional, 25);

    let missing = Call::parse(
        "ply_diff",
        json!({"base": null}).as_object().unwrap().clone(),
    );
    let refusal = missing.unwrap().unwrap_err();
    assert!(refusal.contains("missing field `base`"), "{refusal}");
}

/// A tool that the server doesn't have is a protocol error, as the
/// specification says. Arguments that a tool refuses are the tool's answer,
/// with `isError`, because the client shows that text to the model, which
/// can then correct the call. A misspelled argument must not be ignored: the
/// call would answer another question than the one that was asked.
#[test]
fn an_unknown_tool_is_a_protocol_error_and_bad_arguments_are_the_tools_answer() {
    let stub = Stub::default();
    let output = talk(
        &here(),
        &stub,
        &[
            initialize(json!({})),
            request(1, "tools/call", call("ply_status", json!({}))),
            request(2, "tools/call", call("ply_ack", json!({}))),
            request(3, "tools/call", json!({"arguments": {}})),
            request(
                4,
                "tools/call",
                json!({"name": "ply_check", "arguments": []}),
            ),
            request(
                5,
                "tools/call",
                call("ply_check", json!({"min_severty": "error"})),
            ),
            request(6, "tools/call", call("ply_check", json!({"strict": "yes"}))),
            request(7, "tools/call", call("ply_check", json!({"limit": 0}))),
            request(
                8,
                "tools/call",
                call("ply_diff", json!({"base": "main", "limit": 1001})),
            ),
            request(9, "tools/call", call("ply_diff", json!({}))),
            request(10, "tools/call", call("ply_context", json!({"paths": []}))),
            request(
                11,
                "tools/call",
                call("ply_context", json!({"paths": ["a"], "format": "html"})),
            ),
            request(12, "tools/call", json!({"name": "ply_check"})),
        ],
    );
    assert_eq!(
        answer(&output, 1)["error"]["message"],
        "Unknown tool: ply_status"
    );
    for id in 1..=4 {
        assert_eq!(answer(&output, id)["error"]["code"], -32602, "{output:?}");
    }
    let refusal = |id| {
        let (texts, failed) = blocks(answer(&output, id));
        assert!(failed, "{output:?}");
        texts[0].to_string()
    };
    assert!(
        refusal(5).contains("unknown field `min_severty`"),
        "{}",
        refusal(5)
    );
    assert!(
        refusal(6).starts_with("Invalid arguments for tool ply_check"),
        "{}",
        refusal(6)
    );
    assert!(
        refusal(7).contains("`limit` must be from 1 to 1000"),
        "{}",
        refusal(7)
    );
    assert!(refusal(8).contains("`limit`"), "{}", refusal(8));
    assert!(
        refusal(9).contains("missing field `base`"),
        "{}",
        refusal(9)
    );
    assert!(refusal(10).contains("at least one file"), "{}", refusal(10));
    assert!(
        refusal(11).contains("format") || refusal(11).contains("html"),
        "{}",
        refusal(11)
    );
    assert!(!blocks(answer(&output, 12)).1);
    // Only the call without arguments reached a query.
    assert_eq!(stub.calls().len(), 1);
}

/// `ply_context` returns what `ply context` prints, in the first block, so
/// the bundle has one definition. The second block gives each doc's hash,
/// which the caller needs to ask for a later bundle without that text.
#[test]
fn the_context_tool_returns_the_bundle_and_the_hashes_of_its_docs() {
    let stub = Stub::default();
    let arguments = |extra: Value| {
        let mut arguments =
            json!({"paths": ["src/fee.rs"], "token_budget": 900, "change": "openspec/changes/a"});
        arguments
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        call("ply_context", arguments)
    };
    let hash = leave_out_seen(&mut bundle(), &[])[0].hash.clone();
    let output = talk(
        &here(),
        &stub,
        &[
            initialize(json!({})),
            request(1, "tools/call", arguments(json!({}))),
            request(2, "tools/call", arguments(json!({"format": "json"}))),
            request(
                3,
                "tools/call",
                arguments(json!({"exclude_doc_hashes": [hash]})),
            ),
        ],
    );
    let (markdown, failed) = blocks(answer(&output, 1));
    assert!(!failed);
    assert_eq!(markdown[0], bundle().markdown());
    assert_eq!(markdown.len(), 2);
    assert!(
        markdown[1].contains(&format!("- `docs/fee.md`: {hash}\n")),
        "{}",
        markdown[1]
    );

    let (as_json, _) = blocks(answer(&output, 2));
    let printed: Value = serde_json::from_str(as_json[0]).unwrap();
    assert_eq!(printed, serde_json::to_value(bundle()).unwrap());

    let (again, _) = blocks(answer(&output, 3));
    assert!(!again[0].contains("The fee is flat"), "{}", again[0]);
    assert!(
        again[0].contains("`docs/fee.md`") && again[0].contains(&hash),
        "{}",
        again[0]
    );
    assert!(
        again[1].contains(&format!("{hash} (text left out)")),
        "{}",
        again[1]
    );

    let expected = "context [\"src/fee.rs\"] Some(900) Some(\"openspec/changes/a\")";
    assert!(
        stub.calls().iter().all(|call| call.ends_with(expected)),
        "{:?}",
        stub.calls()
    );
}

/// `ply_check` and `ply_diff` return the command's envelope. By default it
/// is a view: one diagnostic for one cause, a page, and no evidence. With
/// the view turned off, the result is what the command prints with
/// `--json`, plus `view`. In both, `passed` is the verdict on everything.
#[test]
fn the_check_and_diff_tools_return_the_commands_envelope_as_a_view() {
    let stub = Stub::default();
    let whole = json!({"collapsed": false, "limit": 1000});
    let output = talk(
        &here(),
        &stub,
        &[
            initialize(json!({})),
            request(1, "tools/call", call("ply_check", json!({"strict": true}))),
            request(2, "tools/call", call("ply_check", whole)),
            request(
                3,
                "tools/call",
                call(
                    "ply_check",
                    json!({"min_severity": "error", "strict": true}),
                ),
            ),
            request(
                4,
                "tools/call",
                call("ply_diff", json!({"base": "main", "fail_on": "errors"})),
            ),
            request(
                5,
                "tools/call",
                call(
                    "ply_diff",
                    json!({"base": "main", "include_evidence": true, "min_severity": "error", "limit": 1, "offset": 1}),
                ),
            ),
            request(
                6,
                "tools/call",
                call(
                    "ply_check",
                    json!({"collapsed": false, "limit": 2, "offset": 1}),
                ),
            ),
        ],
    );
    fn view(value: &impl serde::Serialize) -> Value {
        serde_json::to_value(value).unwrap()
    }
    let default = CheckOutput::new(report(), true).viewed(CheckView::default());
    assert_eq!(first_json(answer(&output, 1)), view(&default));
    assert_eq!(default.report.diagnostics.len(), 3);

    let mut everything = first_json(answer(&output, 2));
    let shown = everything.as_object_mut().unwrap().remove("view").unwrap();
    assert_eq!(everything, view(&CheckOutput::new(report(), false)));
    assert_eq!(
        (shown["matched"].clone(), shown["returned"].clone()),
        (json!(4), json!(4))
    );

    let errors = first_json(answer(&output, 3));
    assert_eq!(errors["diagnostics"], json!([]));
    assert_eq!(errors["passed"], false);

    let diff = first_json(answer(&output, 4));
    let expected = DiffOutput::new(pr_report("main"), FailOn::Errors).viewed(DiffView::default());
    assert_eq!(diff, view(&expected));
    assert_eq!(
        (diff["passed"].clone(), diff["fail_on"].clone()),
        (json!(false), json!("errors"))
    );
    assert_eq!(diff["view"]["include_evidence"], false);

    let paged = first_json(answer(&output, 5));
    let page = Page {
        offset: 1,
        limit: 1,
    };
    let expected = DiffOutput::new(pr_report("main"), FailOn::None).viewed(DiffView {
        include_evidence: true,
        min_severity: Some(Severity::Error),
        page,
    });
    assert_eq!(paged, view(&expected));
    assert_eq!(paged["counts"]["unacknowledged"], 2);

    // A page is a part of the list, and it says how long the list is, so
    // the caller knows to read on.
    let page = first_json(answer(&output, 6));
    let codes: Vec<&str> = (page["diagnostics"].as_array().unwrap().iter())
        .map(|diagnostic| diagnostic["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, ["W_HASH_RULES_CHANGED", "W_BODY_DRIFT"]);
    assert_eq!(
        (
            page["view"]["matched"].clone(),
            page["view"]["returned"].clone()
        ),
        (json!(4), json!(2))
    );

    let calls = stub.calls();
    assert!(
        calls[3].ends_with("diff main Errors evidence=false"),
        "{calls:?}"
    );
    assert!(
        calls[4].ends_with("diff main None evidence=true"),
        "{calls:?}"
    );
}

/// A query that fails is the tool's answer, with the text that the command
/// prints after `error:`, and the next call still works. The path check is
/// the query's: the server passes the paths on and adds none.
#[test]
fn a_query_that_fails_is_the_tools_answer() {
    let stub = Stub::default();
    let output = talk(
        &here(),
        &stub,
        &[
            initialize(json!({})),
            request(
                1,
                "tools/call",
                call("ply_context", json!({"paths": ["/etc/passwd"]})),
            ),
            request(
                2,
                "tools/call",
                call("ply_context", json!({"paths": ["src/fee.rs"]})),
            ),
        ],
    );
    let (texts, failed) = blocks(answer(&output, 1));
    assert!(failed);
    assert_eq!(
        texts,
        ["`--for /etc/passwd` is outside the repository; pass a path inside the repository"]
    );
    assert!(!blocks(answer(&output, 2)).1);
    assert!(stub.calls()[0].ends_with("context [\"/etc/passwd\"] None None"));
}

const OUTSIDE: &str = "isn't a folder inside the roots that the client lists";

/// The `root` argument comes from the model, so the client decides which
/// folders it may name. After a handshake, the server asks the client for
/// its roots and runs the call only inside one of them. The folder that the
/// server was started in needs no question. Messages that arrive while the
/// server waits are answered afterwards, in order.
#[test]
fn after_a_handshake_a_root_is_checked_against_the_roots_that_the_client_lists() {
    let folders = Folders::new("handshake-roots");
    let served = folders.top.join("served");
    let stub = Stub::default();
    let check =
        |id, folder: &str| request(id, "tools/call", call("ply_check", json!({"root": folder})));
    let roots = |id: &str| json!({"jsonrpc": "2.0", "id": id, "result": {"roots": [{"uri": folders.uri("listed"), "name": "Listed"}]}});
    let output = talk(
        &served,
        &stub,
        &[
            initialize(json!({"roots": {"listChanged": true}})),
            check(1, &folders.path("listed/inner")),
            request(2, "ping", json!({})),
            roots("ply-1"),
            check(3, &folders.path("unlisted")),
            roots("ply-2"),
            check(4, &folders.uri("served")),
            check(5, "relative/path"),
            check(6, &folders.path("missing")),
            roots("ply-3"),
        ],
    );
    let asked: Vec<&Value> = output
        .iter()
        .filter(|m| m.get("method").is_some())
        .collect();
    assert_eq!(asked.len(), 3, "{output:?}");
    assert_eq!(
        asked[0],
        &json!({"jsonrpc": "2.0", "id": "ply-1", "method": "roots/list"})
    );
    assert!(!blocks(answer(&output, 1)).1);
    let (refused, failed) = blocks(answer(&output, 3));
    assert!(failed && refused[0].contains(OUTSIDE), "{refused:?}");
    assert!(!blocks(answer(&output, 4)).1);
    assert!(blocks(answer(&output, 5)).0[0].contains("absolute path"));
    // A folder that doesn't exist is refused in the words for a folder
    // outside the roots, after the same question to the client, so a call
    // can't find out which folders exist.
    assert_eq!(blocks(answer(&output, 6)), blocks(answer(&output, 3)));
    assert_eq!(
        stub.calls(),
        ["inner: check strict=false", "served: check strict=false"]
    );

    // The call that waited for the roots is answered before the ping that
    // arrived during the wait.
    let ids: Vec<&Value> = output.iter().filter_map(|m| m.get("id")).collect();
    let at = |id: u64| ids.iter().position(|found| **found == json!(id)).unwrap();
    assert!(at(1) < at(2), "{output:?}");
}

/// A client that lists no roots can't vouch for a folder, and neither can
/// one that refuses the question. The server then refuses the `root` and
/// says to leave it out. It must not run the call there, and it must not
/// ask a client that didn't declare roots.
#[test]
fn a_root_that_the_client_cannot_vouch_for_is_refused() {
    let folders = Folders::new("no-roots");
    let served = folders.top.join("served");
    let check = |id| {
        request(
            id,
            "tools/call",
            call("ply_check", json!({"root": folders.path("listed")})),
        )
    };

    let stub = Stub::default();
    let output = talk(&served, &stub, &[initialize(json!({})), check(1)]);
    assert_eq!(output.len(), 2, "{output:?}");
    let (text, failed) = blocks(answer(&output, 1));
    assert!(
        failed && text[0].contains("doesn't list its roots"),
        "{text:?}"
    );

    let unsupported = json!({"jsonrpc": "2.0", "id": "ply-1", "error": {"code": -32601, "message": "Roots not supported"}});
    let malformed = json!({"jsonrpc": "2.0", "id": "ply-2", "result": {"roots": "all"}});
    let output = talk(
        &served,
        &stub,
        &[
            initialize(json!({"roots": {}})),
            check(1),
            unsupported,
            check(2),
            malformed,
        ],
    );
    let (text, failed) = blocks(answer(&output, 1));
    assert!(
        failed && text[0].contains("Roots not supported"),
        "{text:?}"
    );
    assert!(blocks(answer(&output, 2)).1);
    assert!(stub.calls().is_empty(), "{:?}", stub.calls());
}

/// The server reads one line at a time and can't stop waiting after a time.
/// A client that gives up on a call cancels it, and the wait for its roots
/// must end there, with no answer to the cancelled call, or the server
/// would answer nothing more. The same holds when the input ends.
#[test]
fn a_wait_for_roots_ends_when_the_call_is_cancelled_or_the_input_ends() {
    let folders = Folders::new("cancelled");
    let served = folders.top.join("served");
    let stub = Stub::default();
    let check = request(
        1,
        "tools/call",
        call("ply_check", json!({"root": folders.path("listed")})),
    );
    let cancel = |id: u64| json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id}});
    let with_roots = || initialize(json!({"roots": {}}));

    let output = talk(
        &served,
        &stub,
        &[
            with_roots(),
            check.clone(),
            cancel(9),
            request(2, "ping", json!({})),
            cancel(1),
            // The roots arrive late and would allow the call.
            json!({"jsonrpc": "2.0", "id": "ply-1", "result": {"roots": [{"uri": folders.uri("listed")}]}}),
            request(3, "ping", json!({})),
        ],
    );
    assert!(
        output.iter().all(|message| message["id"] != 1),
        "{output:?}"
    );
    assert!(stub.calls().is_empty(), "{:?}", stub.calls());
    assert_eq!(answer(&output, 2)["result"], json!({}));
    assert_eq!(answer(&output, 3)["result"], json!({}));

    let output = talk(
        &served,
        &stub,
        &[with_roots(), check, request(2, "ping", json!({}))],
    );
    assert!(
        output.iter().all(|message| message["id"] != 1),
        "{output:?}"
    );
    assert_eq!(answer(&output, 2)["result"], json!({}));
    assert!(stub.calls().is_empty());
}

/// While the server waits for the client's roots, it holds the requests
/// that arrive, and a client that never answers could make it hold them
/// without end. Past the limit a request is refused at once, so memory stays
/// bounded and no request goes without an answer.
#[test]
fn a_wait_for_roots_holds_a_bounded_number_of_requests() {
    let folders = Folders::new("bounded-wait");
    let served = folders.top.join("served");
    let stub = Stub::default();
    let mut messages = vec![
        initialize(json!({"roots": {}})),
        request(
            1,
            "tools/call",
            call("ply_check", json!({"root": folders.path("listed")})),
        ),
    ];
    // A notification and a stray answer get no answer, so they take no
    // place: a client that reports progress can't crowd out its requests.
    messages.extend((0..70).map(|at| json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progress": at}})));
    messages.extend(
        (0..5).map(|at| json!({"jsonrpc": "2.0", "id": format!("stray-{at}"), "result": {}})),
    );
    messages.extend(
        (0..70).map(
            |_| json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "x"}}),
        ),
    );
    messages.extend((100..170).map(|id| request(id, "ping", json!({}))));
    let output = talk(&served, &stub, &messages);
    let refused: Vec<&Value> = (output.iter())
        .filter(|message| message["error"]["code"] == -32603)
        .collect();
    assert_eq!(refused.len(), 6, "{output:?}");
    assert_eq!(refused[0]["id"], 164);
    for id in 100..164 {
        assert_eq!(answer(&output, id)["result"], json!({}));
    }
    assert!(stub.calls().is_empty());
}

/// A stateless server can't ask the client anything on this transport. A
/// call that needs the client's roots is answered with a request for them,
/// and the client calls again with its roots. The server keeps nothing in
/// between, so the second call alone decides.
#[test]
fn a_stateless_call_gets_the_clients_roots_in_a_second_call() {
    let folders = Folders::new("stateless-roots");
    let served = folders.top.join("served");
    let stub = Stub::default();
    let with_roots = || json!({"roots": {}});
    let check = |folder: &str| call("ply_check", json!({"root": folders.path(folder)}));
    let answered = |folder: &str, uri: String| {
        let mut params = check(folder);
        params["inputResponses"] = json!({"roots": {"roots": [{"uri": uri}]}});
        params
    };
    let mut malformed = check("listed");
    malformed["inputResponses"] = json!({"roots": {"roots": [{"name": "no uri"}]}});
    let mut other_key = check("listed");
    other_key["inputResponses"] = json!({"other": {}});

    let output = talk(
        &served,
        &stub,
        &[
            stateless(1, "tools/call", check("listed/inner"), with_roots()),
            stateless(
                2,
                "tools/call",
                answered("listed/inner", folders.uri("listed")),
                with_roots(),
            ),
            stateless(
                3,
                "tools/call",
                answered("unlisted", folders.uri("listed")),
                with_roots(),
            ),
            stateless(4, "tools/call", check("listed"), json!({})),
            stateless(5, "tools/call", malformed, with_roots()),
            stateless(6, "tools/call", other_key, with_roots()),
            stateless(7, "tools/call", check("served"), json!({})),
            stateless(
                8,
                "tools/call",
                answered("missing", folders.uri("listed")),
                with_roots(),
            ),
            stateless(9, "tools/call", check("missing"), with_roots()),
        ],
    );
    assert_eq!(output.len(), 9);
    assert!(
        output.iter().all(|message| message.get("method").is_none()),
        "{output:?}"
    );

    for id in [1, 6, 9] {
        let asked = &answer(&output, id)["result"];
        assert_eq!(asked["resultType"], "input_required", "{output:?}");
        assert_eq!(
            asked["inputRequests"],
            json!({"roots": {"method": "roots/list"}})
        );
        assert!(asked.get("content").is_none());
    }
    assert_eq!(answer(&output, 2)["result"]["resultType"], "complete");
    assert!(!blocks(answer(&output, 2)).1);
    let (refused, failed) = blocks(answer(&output, 3));
    assert!(failed && refused[0].contains(OUTSIDE), "{refused:?}");
    let (refused, failed) = blocks(answer(&output, 4));
    assert!(
        failed && refused[0].contains("doesn't list its roots"),
        "{refused:?}"
    );
    assert_eq!(answer(&output, 5)["error"]["code"], -32602);
    assert!(!blocks(answer(&output, 7)).1);
    // A folder that doesn't exist reads as one outside the roots, in the
    // answer and in the exchange before it.
    assert_eq!(blocks(answer(&output, 8)), blocks(answer(&output, 3)));
    assert_eq!(
        stub.calls(),
        ["inner: check strict=false", "served: check strict=false"]
    );
}

/// Every call names a tool whose arguments parse to the same call, so the
/// `root` of each tool is checked: a tool that skipped the check would be
/// the one that an agent uses to read another folder.
#[test]
fn every_tool_checks_its_root() {
    let folders = Folders::new("every-tool");
    let served = folders.top.join("served");
    let stub = Stub::default();
    let unlisted = folders.path("unlisted");
    let arguments = [
        ("ply_context", json!({"paths": ["a"], "root": unlisted})),
        ("ply_check", json!({"root": unlisted})),
        ("ply_diff", json!({"base": "main", "root": unlisted})),
        ("ply_search", json!({"query":"fee", "root":unlisted})),
    ];
    for (tool, arguments) in &arguments {
        let parsed = Call::parse(tool, arguments.as_object().unwrap().clone())
            .unwrap()
            .unwrap();
        assert_eq!(parsed.root(), Some(unlisted.as_str()), "{tool}");
    }
    let mut messages = vec![initialize(json!({}))];
    for (id, (tool, arguments)) in (1..).zip(&arguments) {
        messages.push(request(id, "tools/call", call(tool, arguments.clone())));
    }
    let output = talk(&served, &stub, &messages);
    for id in 1..=arguments.len() as u64 {
        assert!(blocks(answer(&output, id)).1, "{output:?}");
    }
    assert!(stub.calls().is_empty());
}
