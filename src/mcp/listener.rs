//! The remote MCP listener: OAuth routes plus `POST /mcp`, nothing else.
//! The web UI router is never mounted here; every other path is a plain 404.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use serde_json::{Value, json};

use super::oauth::oauth_routes;
use super::store::Store;
use super::{McpState, cli, rpc};
use crate::server::AppState;

const DEFAULT_PORT: u16 = 4289;
const MAX_MCP_BODY: usize = 1024 * 1024;

pub fn router(state: Arc<McpState>) -> Router {
    let mcp = post(mcp_post)
        .fallback(method_not_allowed)
        .layer(DefaultBodyLimit::max(MAX_MCP_BODY))
        .layer(middleware::from_fn(no_store));
    oauth_routes()
        .route("/mcp", mcp)
        .layer(middleware::from_fn_with_state(state.clone(), host_check))
        .with_state(state)
}

/// Host part of an authority or URL, lowercased, port and userinfo dropped.
fn host_of(authority: &str) -> String {
    let a = authority.split_once("://").map_or(authority, |(_, r)| r);
    let a = a.split(['/', '?', '#']).next().unwrap_or("");
    let a = a.rsplit_once('@').map_or(a, |(_, h)| h);
    let host = if a.starts_with('[') {
        a.split_once(']').map_or(a, |(h, _)| &a[..=h.len()])
    } else {
        a.split(':').next().unwrap_or("")
    };
    host.to_ascii_lowercase()
}

async fn host_check(State(st): State<Arc<McpState>>, req: Request, next: Next) -> Response {
    let ok = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|h| {
            let got = host_of(h);
            !got.is_empty() && got == host_of(&st.public_url)
        });
    if !ok {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(req).await
}

async fn no_store(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

async fn method_not_allowed() -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response()
}

fn unauthorized(st: &McpState) -> Response {
    let challenge = format!(
        "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource\"",
        st.public_url.trim_end_matches('/')
    );
    let mut res = StatusCode::UNAUTHORIZED.into_response();
    if let Ok(v) = HeaderValue::from_str(&challenge) {
        res.headers_mut().insert(header::WWW_AUTHENTICATE, v);
    }
    res
}

/// `Authorization: Bearer <token>` with exactly one space and a non-empty token without whitespace.
fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let v = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = v.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty() && !token.contains(char::is_whitespace)).then_some(token)
}

fn json_response(status: StatusCode, v: &Value) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json")], v.to_string()).into_response()
}

fn rpc_error(code: i32, message: &str) -> Response {
    json_response(StatusCode::OK, &json!({ "jsonrpc": "2.0", "id": null, "error": { "code": code, "message": message } }))
}

async fn mcp_post(State(st): State<Arc<McpState>>, req: Request<Body>) -> Response {
    let (parts, body) = req.into_parts();
    let Some(token) = bearer_token(&parts.headers).map(str::to_string) else { return unauthorized(&st) };
    // The store does file I/O under a lock; a failed lookup or join is a denial, never an allow.
    let st2 = st.clone();
    let ok = tokio::task::spawn_blocking(move || st2.store.verify_access(&token)).await.unwrap_or(false);
    if !ok {
        return unauthorized(&st);
    }

    let bytes = match axum::body::to_bytes(body, MAX_MCP_BODY).await {
        Ok(b) => b,
        Err(_) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return rpc_error(-32700, "Parse error");
    };
    match &value {
        Value::Array(_) => return rpc_error(-32600, "Invalid Request: batches are not supported"),
        // A client's reply to a server request (none are ever sent): acknowledge, no answer.
        Value::Object(o) if !o.contains_key("method") => return StatusCode::ACCEPTED.into_response(),
        _ => {}
    }
    match rpc::handle_rpc(&st.inner, &st.app, value).await {
        Some(resp) => json_response(StatusCode::OK, &resp),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// Starts the listener when `mcp-public-url` (https) and a passphrase are configured.
pub async fn serve_if_configured(app: AppState, store_path: PathBuf) -> Result<Option<tokio::task::JoinHandle<()>>, String> {
    let port = std::env::var("TASK_MCP_PORT").ok().and_then(|p| p.parse::<u16>().ok()).unwrap_or(DEFAULT_PORT);
    let url = crate::config::read_config_value("mcp-public-url");
    Ok(serve_with(app, store_path, url, port).await?.map(|(h, _)| h))
}

/// `serve_if_configured` with the public URL and port injected (port 0 picks a free one).
pub async fn serve_with(
    app: AppState,
    store_path: PathBuf,
    public_url: Option<String>,
    port: u16,
) -> Result<Option<(tokio::task::JoinHandle<()>, SocketAddr)>, String> {
    let public_url = match cli::check_public_url(public_url.as_deref()) {
        Ok(u) => u,
        Err(why) => {
            println!("task serve: remote MCP listener off (mcp-public-url {})", why);
            return Ok(None);
        }
    };
    let store = Store::open(&store_path);
    if !store.has_passphrase() {
        println!("task serve: remote MCP listener off (no passphrase; run `task mcp set-passphrase`)");
        return Ok(None);
    }
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| format!("Failed to bind 127.0.0.1:{}: {}", port, e))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let state = Arc::new(McpState { store, public_url, inner: crate::server::router(app.clone()), app });
    println!("task serve: remote MCP listening on {} for {}", addr, state.public_url);
    let handle = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, router(state)).await {
            eprintln!("task serve: remote MCP listener stopped: {}", e);
        }
    });
    Ok(Some((handle, addr)))
}
