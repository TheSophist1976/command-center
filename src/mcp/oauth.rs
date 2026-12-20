//! OAuth discovery metadata and dynamic client registration (RFC 7591).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use super::McpState;
use super::store::{CLIENT_CAP_REACHED, Store};

/// Registered clients allowed in total, so unauthenticated callers cannot grow the auth file forever.
const MAX_CLIENTS: usize = 20;

/// Most distinct redirect URIs one client may register.
const MAX_REDIRECT_URIS: usize = 5;
const MAX_BODY_BYTES: usize = 8 * 1024;

const CLAUDE_CALLBACKS: [&str; 2] = [
    "https://claude.ai/api/mcp/auth_callback",
    "https://claude.com/api/mcp/auth_callback",
];

pub fn oauth_routes() -> Router<Arc<McpState>> {
    Router::new()
        .route("/.well-known/oauth-protected-resource", get(protected_resource))
        .route("/.well-known/oauth-authorization-server", get(authorization_server))
        .route("/register", post(register).layer(DefaultBodyLimit::max(MAX_BODY_BYTES)))
}

fn base(state: &McpState) -> &str {
    state.public_url.trim_end_matches('/')
}

async fn protected_resource(State(st): State<Arc<McpState>>) -> Json<Value> {
    let b = base(&st);
    Json(json!({
        "resource": format!("{b}/mcp"),
        "authorization_servers": [b],
        "bearer_methods_supported": ["header"],
    }))
}

async fn authorization_server(State(st): State<Arc<McpState>>) -> Json<Value> {
    let b = base(&st);
    Json(json!({
        "issuer": b,
        "authorization_endpoint": format!("{b}/authorize"),
        "token_endpoint": format!("{b}/token"),
        "registration_endpoint": format!("{b}/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
    }))
}

async fn register(State(st): State<Arc<McpState>>, body: Bytes) -> (StatusCode, Json<Value>) {
    let allow_local = std::env::var("TASK_MCP_ALLOW_LOCAL_REDIRECT").is_ok_and(|v| v == "1");
    let (status, v) = register_with(&st.store, &body, allow_local);
    (status, Json(v))
}

fn err(status: StatusCode, code: &str) -> (StatusCode, Value) {
    (status, json!({ "error": code }))
}

/// `http://localhost` or `http://127.0.0.1`, optional port, optional path; no fragment.
fn is_loopback_uri(uri: &str) -> bool {
    let Some(rest) = uri.strip_prefix("http://") else { return false };
    if uri.contains('#') {
        return false;
    }
    let authority = rest.split(['/', '?']).next().unwrap_or("");
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    (host == "localhost" || host == "127.0.0.1") && port.is_none_or(|p| p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok())
}

fn redirect_allowed(uri: &str, allow_local: bool) -> bool {
    CLAUDE_CALLBACKS.contains(&uri) || (allow_local && is_loopback_uri(uri))
}

/// Registration logic with the loopback flag injected (the handler reads it from the environment).
pub fn register_with(store: &Store, body: &[u8], allow_local: bool) -> (StatusCode, Value) {
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return err(StatusCode::BAD_REQUEST, "invalid_client_metadata");
    };
    let Some(list) = v.get("redirect_uris").and_then(Value::as_array) else {
        return err(StatusCode::BAD_REQUEST, "invalid_client_metadata");
    };
    let Some(mut uris) = list.iter().map(|u| u.as_str().map(str::to_string)).collect::<Option<Vec<_>>>() else {
        return err(StatusCode::BAD_REQUEST, "invalid_client_metadata");
    };
    let name = match v.get("client_name") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.chars().filter(|c| !c.is_control()).take(200).collect::<String>()),
        Some(_) => return err(StatusCode::BAD_REQUEST, "invalid_client_metadata"),
    };
    let mut seen = std::collections::HashSet::new();
    uris.retain(|u| seen.insert(u.clone()));
    if uris.is_empty() || uris.len() > MAX_REDIRECT_URIS || !uris.iter().all(|u| redirect_allowed(u, allow_local)) {
        return err(StatusCode::BAD_REQUEST, "invalid_redirect_uri");
    }
    let client = match store.register_client_capped(MAX_CLIENTS, uris, name) {
        Ok(c) => c,
        Err(e) if e == CLIENT_CAP_REACHED => return err(StatusCode::TOO_MANY_REQUESTS, "too_many_clients"),
        Err(e) => {
            eprintln!("mcp: client registration failed: {e}");
            return err(StatusCode::INTERNAL_SERVER_ERROR, "server_error");
        }
    };
    let mut out = json!({
        "client_id": client.client_id,
        "redirect_uris": client.redirect_uris,
        "token_endpoint_auth_method": "none",
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
    });
    if let Some(n) = client.name {
        out["client_name"] = Value::String(n);
    }
    (StatusCode::CREATED, out)
}
