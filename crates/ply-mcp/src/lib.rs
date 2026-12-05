use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
}

/// Returns the MCP tool manifest advertised by `ply mcp`.
pub fn advertised_tools() -> Vec<McpToolSpec> {
    vec![
        McpToolSpec {
            name: "ply_context",
            description: "Compile an authority-ranked, token-budgeted bundle of invariants, contracts, specs, and active ADRs for the target source files.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "paths": { "type": "array", "items": { "type": "string" } },
                    "token_budget": { "type": "integer", "default": 6000 }
                },
                "required": ["paths"]
            }),
        },
        McpToolSpec {
            name: "ply_check",
            description: "Verify semantic code anchors and detect signature or body drift against .ply/anchors.lock.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "strict": { "type": "boolean", "default": false }
                }
            }),
        },
        McpToolSpec {
            name: "ply_graph",
            description: "Return the repository's document-to-symbol knowledge graph summary.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
    ]
}
