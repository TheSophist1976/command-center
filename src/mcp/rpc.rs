//! JSON-RPC 2.0 and the MCP methods this server speaks. Transport-independent:
//! the HTTP layer hands in a parsed body and sends back whatever comes out.

use super::tools;
use crate::server::AppState;
use axum::Router;
use serde_json::{Value, json};

const SUPPORTED_VERSIONS: [&str; 3] = ["2025-03-26", "2025-06-18", "2025-11-25"];
const DEFAULT_VERSION: &str = "2025-06-18";

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// Handles one JSON-RPC message. `None` for notifications (no `id`), which get no response.
pub async fn handle_rpc(inner: &Router, state: &AppState, body: Value) -> Option<Value> {
    let Some(obj) = body.as_object() else {
        return Some(error(Value::Null, -32600, "Invalid Request: expected a JSON object"));
    };
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return Some(error(obj.get("id").cloned().unwrap_or(Value::Null), -32600, "Invalid Request: missing method"));
    };
    let Some(id) = obj.get("id").cloned() else {
        return None; // notification, e.g. notifications/initialized
    };
    let params = obj.get("params").cloned().unwrap_or(Value::Null);

    Some(match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
            let version = if SUPPORTED_VERSIONS.contains(&asked) { asked } else { DEFAULT_VERSION };
            result(id, json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "command-center", "version": env!("CARGO_PKG_VERSION") },
            }))
        }
        "ping" => result(id, json!({})),
        "tools/list" => result(id, json!({ "tools": tools::tool_list() })),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(error(id, -32602, "Invalid params: missing tool name"));
            };
            if !tools::tool_list().iter().any(|t| t["name"] == name) {
                return Some(error(id, -32602, &format!("Unknown tool: {}", name)));
            }
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            result(id, tools::call_tool(inner, state, name, args).await)
        }
        _ => error(id, -32601, &format!("Method not found: {}", method)),
    })
}
