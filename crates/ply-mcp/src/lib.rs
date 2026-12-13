use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
}

/// Returns the read-only MCP tool manifest advertised by `ply mcp --manifest`
/// and planned for the Deliverable 7 stdio MCP server.
pub fn advertised_tools() -> Vec<McpToolSpec> {
    vec![
        McpToolSpec {
            name: "ply_context",
            description: "Compile an authority-ranked, token-budgeted bundle of invariants, contracts, specs, and active ADRs for the target source files.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "paths": { "type": "array", "items": { "type": "string" } },
                    "token_budget": { "type": "integer", "default": 6000 },
                    "exclude_doc_hashes": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Content hashes already seen in this session so repeated calls can omit unchanged bodies."
                    },
                    "root": { "type": "string" }
                },
                "required": ["paths"]
            }),
        },
        McpToolSpec {
            name: "ply_search",
            description: "Search active repository docs with authority, kind, and graph-joined code-anchor filters.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "kinds": { "type": "array", "items": { "type": "string" } },
                    "authorities": { "type": "array", "items": { "type": "string" } },
                    "include_inactive": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "default": 20 },
                    "offset": { "type": "integer", "default": 0 },
                    "root": { "type": "string" }
                },
                "required": ["query"]
            }),
        },
        McpToolSpec {
            name: "ply_status",
            description: "Return deterministic spec-status snapshots combining declared status, resolved versus planned anchor progress, evidence tier, and drift state.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "docs": { "type": "array", "items": { "type": "string" } },
                    "work_item": { "type": "string" },
                    "include_inactive": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "default": 50 },
                    "offset": { "type": "integer", "default": 0 },
                    "root": { "type": "string" }
                }
            }),
        },
        McpToolSpec {
            name: "ply_check",
            description: "Verify semantic code anchors and detect signature, body, file, or intent drift against .ply/anchors.lock.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "strict": { "type": "boolean", "default": false },
                    "collapsed": { "type": "boolean", "default": true },
                    "min_severity": { "type": "string", "enum": ["error", "warning", "note"] },
                    "limit": { "type": "integer", "default": 100 },
                    "offset": { "type": "integer", "default": 0 },
                    "root": { "type": "string" }
                }
            }),
        },
        McpToolSpec {
            name: "ply_diff",
            description: "Compare repository drift, weakened ply.toml settings, and lock acknowledgments against a git base ref.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "base": { "type": "string" },
                    "fail_on": {
                        "type": "string",
                        "enum": ["none", "errors", "binding", "strict"],
                        "default": "none"
                    },
                    "include_evidence": { "type": "boolean", "default": false },
                    "min_severity": { "type": "string", "enum": ["error", "warning", "note"] },
                    "limit": { "type": "integer", "default": 100 },
                    "offset": { "type": "integer", "default": 0 },
                    "root": { "type": "string" }
                },
                "required": ["base"]
            }),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The MCP surface exposes exactly five read-only tools: no `ply_graph`, no
    /// write commands (`ply_ack`, `ply_render`), compact defaults, and no
    /// host file-path input for CI test reports on `ply_status`.
    #[test]
    fn advertised_tools_match_five_read_only_surface_and_compact_defaults() {
        let tools = advertised_tools();
        let names: Vec<&str> = tools.iter().map(|t| t.name).collect();
        assert_eq!(
            names,
            vec![
                "ply_context",
                "ply_search",
                "ply_status",
                "ply_check",
                "ply_diff",
            ]
        );

        let check = tools.iter().find(|t| t.name == "ply_check").unwrap();
        assert_eq!(
            check.input_schema["properties"]["collapsed"]["default"],
            true
        );

        let diff = tools.iter().find(|t| t.name == "ply_diff").unwrap();
        assert_eq!(
            diff.input_schema["properties"]["include_evidence"]["default"],
            false
        );

        let status = tools.iter().find(|t| t.name == "ply_status").unwrap();
        let props = status.input_schema["properties"].as_object().unwrap();
        assert!(
            !props
                .keys()
                .any(|k| k.contains("ci") || k.contains("report")),
            "ply_status over MCP must not accept arbitrary host report paths: {props:?}"
        );
    }
}
