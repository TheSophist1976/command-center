//! OAuth discovery metadata and dynamic client registration (RFC 7591).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::rejection::{FormRejection, QueryRejection};
use axum::extract::{DefaultBodyLimit, Form, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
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
        .route(
            "/authorize",
            get(authorize_page).post(authorize_submit).layer(DefaultBodyLimit::max(MAX_BODY_BYTES)),
        )
        .route("/token", post(token).layer(DefaultBodyLimit::max(MAX_BODY_BYTES)))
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
    // Store access takes a file lock and may fsync: keep it off the async workers.
    let joined = tokio::task::spawn_blocking(move || register_with(&st.store, &body, allow_local)).await;
    let (status, v) = joined.unwrap_or_else(|_| err(StatusCode::INTERNAL_SERVER_ERROR, "server_error"));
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

// ---- /authorize ----

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct AuthParams {
    response_type: String,
    client_id: String,
    redirect_uri: String,
    code_challenge: String,
    code_challenge_method: String,
    state: Option<String>,
    passphrase: String,
}

/// Serializes passphrase attempts so the lockout check and the recorded attempt cannot interleave.
static ATTEMPT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Percent-encodes everything outside the RFC 3986 unreserved set.
fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn page(status: StatusCode, body: String) -> Response {
    let mut res = (status, body).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; form-action 'self' https://claude.ai https://claude.com; frame-ancestors 'none'"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    res
}

fn shell(inner: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Command Center</title>\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<style>body{{font-family:system-ui,sans-serif;max-width:28rem;margin:3rem auto;padding:0 1rem}}\
input,button{{font:inherit;padding:.5rem;width:100%;box-sizing:border-box;margin:.5rem 0}}\
.err{{color:#b00020}}</style></head><body>{inner}</body></html>"
    )
}

fn error_page(status: StatusCode, msg: &str) -> Response {
    page(status, shell(&format!("<h1>Command Center</h1><p class=\"err\">{}</p>", html_escape(msg))))
}

fn bad_request() -> Response {
    error_page(StatusCode::BAD_REQUEST, "This authorization request is invalid.")
}

fn consent_page(status: StatusCode, client: &super::store::Client, p: &AuthParams, error: Option<&str>) -> Response {
    let name = client.name.as_deref().filter(|n| !n.is_empty()).unwrap_or("An application");
    let mut hidden = String::new();
    let mut field = |k: &str, v: &str| hidden.push_str(&format!("<input type=\"hidden\" name=\"{}\" value=\"{}\">", k, html_escape(v)));
    field("response_type", &p.response_type);
    field("client_id", &p.client_id);
    field("redirect_uri", &p.redirect_uri);
    field("code_challenge", &p.code_challenge);
    field("code_challenge_method", &p.code_challenge_method);
    if let Some(s) = &p.state {
        field("state", s);
    }
    let err = error.map(|e| format!("<p class=\"err\">{}</p>", html_escape(e))).unwrap_or_default();
    let inner = format!(
        "<h1>Authorize access</h1><p><strong>{}</strong> is asking to read and change your tasks in Command Center.</p>\
<p>It will be sent to <code>{}</code>. You will be sent back only to the address shown above.</p>{err}\
<form method=\"post\" action=\"/authorize\">{hidden}\
<label>Passphrase<input type=\"password\" name=\"passphrase\" autocomplete=\"current-password\" autofocus required></label>\
<button type=\"submit\">Approve</button></form>",
        html_escape(name),
        html_escape(&p.redirect_uri),
    );
    page(status, shell(&inner))
}

fn challenge_ok(c: &str) -> bool {
    (43..=128).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

/// Validates the request against the store. Never redirects: every failure is a 400 page.
fn validate(store: &Store, p: &AuthParams) -> Result<super::store::Client, Response> {
    let client = store.get_client(&p.client_id).ok_or_else(bad_request)?;
    let uri = &p.redirect_uri;
    if !client.redirect_uris.iter().any(|u| u == uri) || uri.contains('#') || uri.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(bad_request());
    }
    if p.response_type != "code" || !challenge_ok(&p.code_challenge) || p.code_challenge_method != "S256" {
        return Err(bad_request());
    }
    Ok(client)
}

async fn authorize_page(State(st): State<Arc<McpState>>, q: Result<Query<AuthParams>, QueryRejection>) -> Response {
    let Ok(Query(p)) = q else { return bad_request() };
    let joined = tokio::task::spawn_blocking(move || match validate(&st.store, &p) {
        Ok(client) => consent_page(StatusCode::OK, &client, &p, None),
        Err(r) => r,
    })
    .await;
    joined.unwrap_or_else(|_| error_page(StatusCode::INTERNAL_SERVER_ERROR, "Server error. Try again later."))
}

async fn authorize_submit(State(st): State<Arc<McpState>>, f: Result<Form<AuthParams>, FormRejection>) -> Response {
    let Ok(Form(p)) = f else { return bad_request() };
    // Fail closed. Validation and the whole critical section (global guard, argon2, store
    // writes) run on a blocking thread; the guard serializes attempts so the lockout check
    // and a recorded failure cannot interleave. Only mismatches are recorded, and a store
    // error is a deny.
    let joined = tokio::task::spawn_blocking(move || match validate(&st.store, &p) {
        Ok(client) => attempt(&st, &client, &p),
        Err(r) => r,
    })
    .await;
    joined.unwrap_or_else(|_| error_page(StatusCode::INTERNAL_SERVER_ERROR, "Server error. Try again later."))
}

fn attempt(st: &McpState, client: &super::store::Client, p: &AuthParams) -> Response {
    let _guard = ATTEMPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    if st.store.locked_out(now) {
        return error_page(StatusCode::TOO_MANY_REQUESTS, "Too many attempts. Try again later.");
    }
    if !st.store.check_passphrase(&p.passphrase) {
        if let Err(e) = st.store.record_failure(now) {
            eprintln!("mcp: could not record failed attempt: {e}");
            return error_page(StatusCode::INTERNAL_SERVER_ERROR, "Server error. Try again later.");
        }
        return consent_page(StatusCode::UNAUTHORIZED, client, p, Some("Incorrect passphrase."));
    }
    let code = match st.store.issue_code(&p.client_id, &p.redirect_uri, &p.code_challenge) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("mcp: could not issue code: {e}");
            return error_page(StatusCode::INTERNAL_SERVER_ERROR, "Server error. Try again later.");
        }
    };
    let sep = if p.redirect_uri.contains('?') { '&' } else { '?' };
    let mut loc = format!("{}{sep}code={}", p.redirect_uri, pct_encode(&code));
    if let Some(s) = &p.state {
        loc.push_str(&format!("&state={}", pct_encode(s)));
    }
    let Ok(loc) = HeaderValue::from_str(&loc) else {
        return error_page(StatusCode::INTERNAL_SERVER_ERROR, "Server error. Try again later.");
    };
    let mut res = page(StatusCode::FOUND, String::new());
    res.headers_mut().insert(header::LOCATION, loc);
    res
}

// ---- /token ----

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct TokenParams {
    grant_type: String,
    code: String,
    client_id: String,
    redirect_uri: String,
    code_verifier: String,
    refresh_token: String,
}

fn token_response(status: StatusCode, body: Value) -> Response {
    let mut h = HeaderMap::new();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(HeaderName::from_static("pragma"), HeaderValue::from_static("no-cache"));
    (status, h, Json(body)).into_response()
}

fn token_error(code: &str) -> Response {
    token_response(StatusCode::BAD_REQUEST, json!({ "error": code }))
}

async fn token(State(st): State<Arc<McpState>>, f: Result<Form<TokenParams>, FormRejection>) -> Response {
    let Ok(Form(p)) = f else { return token_error("invalid_request") };
    // A JoinError (panic in the store) is a plain deny, never a grant.
    tokio::task::spawn_blocking(move || token_blocking(&st, &p)).await.unwrap_or_else(|_| token_error("invalid_grant"))
}

fn token_blocking(st: &McpState, p: &TokenParams) -> Response {
    if p.grant_type.is_empty() {
        return token_error("invalid_request");
    }
    let result = match p.grant_type.as_str() {
        "authorization_code" => {
            if [&p.code, &p.client_id, &p.redirect_uri, &p.code_verifier].iter().any(|v| v.is_empty()) {
                return token_error("invalid_request");
            }
            st.store.redeem_code(&p.code, &p.client_id, &p.redirect_uri, &p.code_verifier)
        }
        "refresh_token" => {
            if p.refresh_token.is_empty() || p.client_id.is_empty() {
                return token_error("invalid_request");
            }
            st.store.refresh(&p.refresh_token, &p.client_id)
        }
        _ => return token_error("unsupported_grant_type"),
    };
    match result {
        Ok(t) => token_response(
            StatusCode::OK,
            json!({
                "access_token": t.access_token,
                "token_type": "Bearer",
                "expires_in": t.expires_in,
                "refresh_token": t.refresh_token,
            }),
        ),
        // Never reveal why a code or token failed (store I/O errors are denied the same way).
        Err(_) => token_error("invalid_grant"),
    }
}
