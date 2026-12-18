//! The read-only MCP server that `ply mcp` runs on standard input and output,
//! and the tools that it offers.
//!
//! The crate holds the protocol: the framing, the two ways a client can open,
//! the tools' schemas, and the checks on a call's arguments. It answers a
//! call through [`Queries`], which the `ply` binary implements with the code
//! behind `ply context`, `ply search`, `ply check`, and `ply diff`.

mod args;
mod call;
mod framing;
mod roots;
mod session;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub use call::Queries;
pub use framing::MAX_LINE_BYTES;
pub use session::{serve, LEGACY_VERSIONS, MODERN_VERSIONS};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
}

/// Returns the tools that `ply mcp` serves, as `ply mcp --manifest` prints
/// them. Every tool only reads. The server answers each tool that is listed
/// here, so a tool whose query isn't built is left out until it is.
pub fn advertised_tools() -> Vec<McpToolSpec> {
    let root = json!({
        "type": "string",
        "description": "Another repository to read: an absolute path or a file:// URI inside the roots that the client lists. Leave it out to read the repository that the server was started in."
    });
    let min_severity = json!({
        "type": "string",
        "enum": ["error", "warning", "note"],
        "description": "The least severe item to list. `warning` lists errors and warnings."
    });
    let limit = json!({
        "type": "integer",
        "minimum": 1,
        "maximum": args::MAX_LIMIT,
        "default": ply_core::query::DEFAULT_LIMIT,
        "description": "The most items to list. `view.matched` in the result counts them all."
    });
    let offset = json!({
        "type": "integer",
        "minimum": 0,
        "default": 0,
        "description": "How many items to skip, to read the next page."
    });
    vec![
        McpToolSpec {
            name: "ply_context",
            description: "Returns the docs that are linked to the given source files: invariants, contracts, specs, and decision records, with binding docs first, inside a token budget. Call it before you edit a file. The result is the Markdown that `ply context` prints. It says when no doc is linked to a file, and how many docs have no link to any code, because a rule can apply without a link.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "description": "The files or folders that you're about to change, relative to the repository or absolute."
                    },
                    "token_budget": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "The most tokens to print. The default is `default_token_budget` in ply.toml, or 6000."
                    },
                    "change": {
                        "type": "string",
                        "description": "The folder or the doc of the change that you're working on, such as `openspec/changes/add-mfa`. Its drafts and proposals then come ahead of other current docs."
                    },
                    "exclude_doc_hashes": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Hashes from earlier results of this tool. A doc whose text has one of them comes back with its header and without its text."
                    },
                    "format": {
                        "type": "string",
                        "enum": ["markdown", "json"],
                        "default": "markdown",
                        "description": "`json` returns what `ply context --json` prints."
                    },
                    "root": root
                },
                "required": ["paths"],
                "additionalProperties": false
            }),
        },
        McpToolSpec {
            name: "ply_check",
            description: "Checks every anchor from a doc to code: whether it still resolves, and whether the code or a binding doc's text changed since the last acknowledgment in .ply/anchors.lock. Call it before you finish a change. The result is JSON: `passed`, `diagnostics`, and the number of anchors that were verified. It doesn't acknowledge anything: a person runs `ply ack` after reading the doc.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "strict": {
                        "type": "boolean",
                        "default": false,
                        "description": "Whether a warning fails the check, as it does in CI."
                    },
                    "collapsed": {
                        "type": "boolean",
                        "default": true,
                        "description": "Whether the diagnostics that one cause explains come as one. `false` lists each, as `ply check --json` does."
                    },
                    "min_severity": min_severity,
                    "limit": limit,
                    "offset": offset,
                    "root": root
                },
                "additionalProperties": false
            }),
        },
        McpToolSpec {
            name: "ply_diff",
            description: "Reports what the working tree changed since a git base: drift that nobody acknowledged, acknowledgments in the lock, binding docs that were added, removed, or retired, and settings in ply.toml that check less. The result is JSON: `passed` for the gate in `fail_on`, `counts`, and `unacknowledged`.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "base": {
                        "type": "string",
                        "description": "The git ref to compare with, such as `main` or `origin/main`."
                    },
                    "fail_on": {
                        "type": "string",
                        "enum": ["none", "errors", "binding", "strict"],
                        "default": "none",
                        "description": "The gate that `passed` answers. With `none`, every report passes, so read `counts` too."
                    },
                    "include_evidence": {
                        "type": "boolean",
                        "default": false,
                        "description": "Whether to pair each drifted anchor with its doc section and the diff of its code, as `ply diff --json` does. The evidence is for the items on the page, and the result is much longer."
                    },
                    "min_severity": min_severity,
                    "limit": limit,
                    "offset": offset,
                    "root": root
                },
                "required": ["base"],
                "additionalProperties": false
            }),
        },
        McpToolSpec {
            name: "ply_search",
            description: "Find Markdown sections by text, including requirements with no link to code. Current docs rank before proposals unless you select a change. Returns the JSON of `ply search --json`, with line ranges, excerpts, authority, evidence and match counts.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Words or identifiers, such as sessionToken."},
                    "kinds": {"type": "array", "items": {"type": "string", "enum": ["invariant", "contract", "spec", "adr", "runbook", "view", "scratch", "doc"]}},
                    "authorities": {"type": "array", "items": {"type": "string", "enum": ["binding", "advisory", "historical", "ephemeral"]}},
                    "path": {"type": "string", "description": "Like --for, keep only docs linked to this file or folder."},
                    "change": {"type": "string", "description": "Rank drafts and proposals from this folder or doc first."},
                    "include_inactive": {"type": "boolean", "default": false, "description": "Also search archived, deprecated and superseded docs."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": ply_core::search::MAX_LIMIT, "default": ply_core::search::DEFAULT_LIMIT},
                    "offset": offset,
                    "root": root
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        },
    ]
}

/// The tools as `tools/list` returns them.
pub(crate) fn tool_list() -> Vec<Value> {
    (advertised_tools().into_iter())
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "inputSchema": tool.input_schema,
                // The tools read the repository and run `git` on it. They
                // reach nothing outside the machine.
                "annotations": { "readOnlyHint": true, "openWorldHint": false },
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
