use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::{Value, json};
use std::sync::Arc;
use task::mcp::McpState;
use task::mcp::oauth::{oauth_routes, register_with};
use task::mcp::store::Store;
use task::server::{AppState, router};
use tower::ServiceExt;

const PUBLIC: &str = "https://omarchy.tail431c5d.ts.net:8443";
const CLAUDE_CB: &str = "https://claude.ai/api/mcp/auth_callback";

fn make() -> (tempfile::TempDir, Arc<McpState>) {
    let dir = tempfile::tempdir().unwrap();
    let mk = || AppState {
        db_path: dir.path().join("tasks.db"),
        notes_dir: dir.path().join("Notes"),
        write_lock: Arc::new(tokio::sync::Mutex::new(())),
        change_tx: tokio::sync::broadcast::channel(16).0,
        update: Arc::new(task::update_state::UpdateState::new("http://127.0.0.1:1".into(), "/nonexistent/task".into(), false)),
    };
    let st = Arc::new(McpState {
        store: Store::open(&dir.path().join("mcp-auth.json")),
        public_url: PUBLIC.to_string(),
        inner: router(mk()),
        app: mk(),
    });
    (dir, st)
}

fn app(st: &Arc<McpState>) -> Router {
    oauth_routes().with_state(st.clone())
}

async fn send(app: Router, req: Request<Body>) -> (StatusCode, Value) {
    let res = app.oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn post_register(body: &str) -> Request<Body> {
    Request::post("/register").header("content-type", "application/json").body(Body::from(body.to_string())).unwrap()
}

#[tokio::test]
async fn metadata_documents_use_public_url() {
    let (_d, st) = make();
    let (s, pr) = send(app(&st), Request::get("/.well-known/oauth-protected-resource").body(Body::empty()).unwrap()).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(pr, json!({
        "resource": format!("{PUBLIC}/mcp"),
        "authorization_servers": [PUBLIC],
        "bearer_methods_supported": ["header"],
    }));
    let (s, am) = send(app(&st), Request::get("/.well-known/oauth-authorization-server").body(Body::empty()).unwrap()).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(am, json!({
        "issuer": PUBLIC,
        "authorization_endpoint": format!("{PUBLIC}/authorize"),
        "token_endpoint": format!("{PUBLIC}/token"),
        "registration_endpoint": format!("{PUBLIC}/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
    }));
}

#[tokio::test]
async fn metadata_trims_trailing_slash_of_public_url() {
    let (_d, st) = make();
    let st2 = Arc::new(McpState {
        store: Store::open(&_d.path().join("mcp-auth.json")),
        public_url: format!("{PUBLIC}/"),
        inner: st.inner.clone(),
        app: st.app.clone(),
    });
    let (_, pr) = send(app(&st2), Request::get("/.well-known/oauth-protected-resource").body(Body::empty()).unwrap()).await;
    assert_eq!(pr["resource"], format!("{PUBLIC}/mcp"));
}

#[tokio::test]
async fn register_returns_client_id_and_persists() {
    let (_d, st) = make();
    let body = json!({"redirect_uris": [CLAUDE_CB], "client_name": "Claude"}).to_string();
    let (s, v) = send(app(&st), post_register(&body)).await;
    assert_eq!(s, StatusCode::CREATED);
    let id = v["client_id"].as_str().unwrap().to_string();
    assert!(!id.is_empty());
    assert_eq!(v["redirect_uris"], json!([CLAUDE_CB]));
    assert_eq!(v["client_name"], "Claude");
    assert_eq!(v["token_endpoint_auth_method"], "none");
    assert_eq!(v["grant_types"], json!(["authorization_code", "refresh_token"]));
    assert_eq!(v["response_types"], json!(["code"]));
    let stored = st.store.get_client(&id).expect("persisted");
    assert_eq!(stored.redirect_uris, vec![CLAUDE_CB.to_string()]);
}

#[tokio::test]
async fn register_accepts_claude_com_callback() {
    let (_d, st) = make();
    let body = json!({"redirect_uris": ["https://claude.com/api/mcp/auth_callback"]}).to_string();
    let (s, v) = send(app(&st), post_register(&body)).await;
    assert_eq!(s, StatusCode::CREATED);
    assert!(v.get("client_name").is_none());
}

#[tokio::test]
async fn register_rejects_non_https_redirect() {
    let (_d, st) = make();
    for uri in ["http://claude.ai/api/mcp/auth_callback", "http://localhost:3000/cb", "http://127.0.0.1/cb"] {
        let (s, v) = send(app(&st), post_register(&json!({"redirect_uris": [uri]}).to_string())).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(v["error"], "invalid_redirect_uri", "{uri}");
    }
}

#[tokio::test]
async fn register_rejects_unknown_redirect_host() {
    let (_d, st) = make();
    for uri in [
        "https://evil.example/api/mcp/auth_callback",
        "https://claude.ai/other",
        "https://claude.ai.evil.example/api/mcp/auth_callback",
        "https://claude.ai/api/mcp/auth_callback#frag",
    ] {
        let (s, v) = send(app(&st), post_register(&json!({"redirect_uris": [uri]}).to_string())).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(v["error"], "invalid_redirect_uri", "{uri}");
    }
    // one bad URI among good ones rejects the whole request; empty list too
    let (s, _) = send(app(&st), post_register(&json!({"redirect_uris": [CLAUDE_CB, "https://evil.example/x"]}).to_string())).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, v) = send(app(&st), post_register(&json!({"redirect_uris": []}).to_string())).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"], "invalid_redirect_uri");
}

#[tokio::test]
async fn register_allows_loopback_only_when_flag_set() {
    let (_d, st) = make();
    let ok = json!({"redirect_uris": ["http://localhost:8080/cb", "http://127.0.0.1/cb"]}).to_string();
    let (s, _) = register_with(&st.store, ok.as_bytes(), true);
    assert_eq!(s, StatusCode::CREATED);
    let (s, v) = register_with(&st.store, ok.as_bytes(), false);
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"], "invalid_redirect_uri");
}

#[tokio::test]
async fn register_rejects_redirect_bypass_attempts() {
    let (_d, st) = make();
    for uri in [
        "https://claude.ai@evil.example/api/mcp/auth_callback",
        "https://CLAUDE.AI/api/mcp/auth_callback",
        "https://claude.ai./api/mcp/auth_callback",
        "https://claude.ai:443/api/mcp/auth_callback",
        "https://claude.ai/api/mcp/auth_callback?x=1",
        "https://claude.ai/api/mcp/auth_callback#f",
    ] {
        for flag in [false, true] {
            let (s, v) = register_with(&st.store, json!({"redirect_uris": [uri]}).to_string().as_bytes(), flag);
            assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}");
            assert_eq!(v["error"], "invalid_redirect_uri", "{uri}");
        }
    }
    for uri in [
        "http://localhost@evil.example/",
        "http://127.0.0.1.evil.example/",
        "http://localhost.evil.example/cb",
        "http://localhost:/",
        "http://localhost:99999/",
        "http://localhost:80/cb#frag",
    ] {
        let (s, v) = register_with(&st.store, json!({"redirect_uris": [uri]}).to_string().as_bytes(), true);
        assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(v["error"], "invalid_redirect_uri", "{uri}");
    }
}

#[tokio::test]
async fn register_rejects_too_many_redirect_uris_and_dedupes() {
    let (_d, st) = make();
    // 6 distinct URIs are impossible with only 2 allowed callbacks, so use loopback ports.
    let many: Vec<String> = (0..6).map(|i| format!("http://localhost:{}/cb", 8000 + i)).collect();
    let (s, v) = register_with(&st.store, json!({"redirect_uris": many}).to_string().as_bytes(), true);
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"], "invalid_redirect_uri");
    // thousands of duplicates collapse to one
    let dups: Vec<&str> = vec![CLAUDE_CB; 3000];
    let (s, v) = register_with(&st.store, json!({"redirect_uris": dups}).to_string().as_bytes(), false);
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(v["redirect_uris"], json!([CLAUDE_CB]));
    let stored = st.store.get_client(v["client_id"].as_str().unwrap()).unwrap();
    assert_eq!(stored.redirect_uris, vec![CLAUDE_CB.to_string()]);
}

#[tokio::test]
async fn register_rejects_oversized_body() {
    let (_d, st) = make();
    let big = json!({"redirect_uris": [CLAUDE_CB], "client_name": "a".repeat(20_000)}).to_string();
    let (s, _) = send(app(&st), post_register(&big)).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn register_sanitizes_client_name() {
    let (_d, st) = make();
    let body = json!({"redirect_uris": [CLAUDE_CB], "client_name": format!("Cl\u{0007}au\nde{}", "x".repeat(300))}).to_string();
    let (s, v) = register_with(&st.store, body.as_bytes(), false);
    assert_eq!(s, StatusCode::CREATED);
    let name = v["client_name"].as_str().unwrap();
    assert_eq!(name.chars().count(), 200);
    assert!(name.starts_with("Claudex"));
    assert!(!name.chars().any(|c| c.is_control()));
    let (s, v) = register_with(&st.store, json!({"redirect_uris": [CLAUDE_CB], "client_name": 5}).to_string().as_bytes(), false);
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"], "invalid_client_metadata");
}

#[tokio::test]
async fn register_rejects_malformed_body() {
    let (_d, st) = make();
    for body in ["not json", "{}", r#"{"redirect_uris":"x"}"#, r#"{"redirect_uris":[1]}"#] {
        let (s, v) = send(app(&st), post_register(body)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(v["error"], "invalid_client_metadata", "{body}");
    }
}

#[tokio::test]
async fn register_caps_number_of_clients() {
    let (_d, st) = make();
    let body = json!({"redirect_uris": [CLAUDE_CB]}).to_string();
    for _ in 0..20 {
        let (s, _) = send(app(&st), post_register(&body)).await;
        assert_eq!(s, StatusCode::CREATED);
    }
    let (s, v) = send(app(&st), post_register(&body)).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(v["error"], "too_many_clients");
    assert_eq!(count_clients(&_d), 20, "rejected registration was not persisted");
}

fn count_clients(d: &tempfile::TempDir) -> usize {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(d.path().join("mcp-auth.json")).unwrap()).unwrap();
    v["clients"].as_array().unwrap().len()
}

#[test]
fn concurrent_registrations_never_exceed_cap() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp-auth.json");
    let body = json!({"redirect_uris": [CLAUDE_CB]}).to_string();
    let handles: Vec<_> = (0..30)
        .map(|_| {
            let (path, body) = (path.clone(), body.clone());
            std::thread::spawn(move || register_with(&Store::open(&path), body.as_bytes(), false))
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let created = results.iter().filter(|(s, _)| *s == StatusCode::CREATED).count();
    let capped: Vec<_> = results.iter().filter(|(s, _)| *s == StatusCode::TOO_MANY_REQUESTS).collect();
    assert_eq!(created, 20);
    assert_eq!(capped.len(), 10);
    assert!(capped.iter().all(|(_, v)| v["error"] == "too_many_clients"));
    assert_eq!(count_clients(&dir), 20);
}

// ---- /authorize and /token ----

const PASS: &str = "correct horse battery";

struct Resp {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: String,
}

async fn raw(app: Router, req: Request<Body>) -> Resp {
    let res = app.oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    Resp { status, headers, body: String::from_utf8_lossy(&bytes).into_owned() }
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&")
}

fn verifier() -> String {
    "v".repeat(50)
}

fn challenge_of(v: &str) -> String {
    use base64::Engine;
    use sha2::Digest;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(v.as_bytes()))
}

fn register(st: &Arc<McpState>) -> String {
    st.store.register_client(vec![CLAUDE_CB.to_string()], Some("Claude".into())).unwrap().client_id
}

fn auth_pairs<'a>(client_id: &'a str, redirect: &'a str, challenge: &'a str, state: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", redirect),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
        ("state", state),
    ]
}

fn get_authorize(pairs: &[(&str, &str)]) -> Request<Body> {
    Request::get(format!("/authorize?{}", form(pairs))).body(Body::empty()).unwrap()
}

fn post_authorize(pairs: &[(&str, &str)], passphrase: &str) -> Request<Body> {
    let mut p = pairs.to_vec();
    p.push(("passphrase", passphrase));
    Request::post("/authorize")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(form(&p)))
        .unwrap()
}

fn post_token(pairs: &[(&str, &str)]) -> Request<Body> {
    Request::post("/token")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(form(pairs)))
        .unwrap()
}

fn query_param(location: &str, key: &str) -> Option<String> {
    let q = location.split_once('?')?.1;
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| {
            let mut out = Vec::new();
            let b = v.as_bytes();
            let mut i = 0;
            while i < b.len() {
                if b[i] == b'%' {
                    out.push(u8::from_str_radix(&v[i + 1..i + 3], 16).unwrap());
                    i += 3;
                } else {
                    out.push(b[i]);
                    i += 1;
                }
            }
            String::from_utf8(out).unwrap()
        })
    })
}

/// Runs a successful consent and returns the authorization code.
async fn get_code(st: &Arc<McpState>, client: &str, chal: &str) -> String {
    let r = raw(app(st), post_authorize(&auth_pairs(client, CLAUDE_CB, chal, "st"), PASS)).await;
    assert_eq!(r.status, StatusCode::FOUND);
    query_param(r.headers["location"].to_str().unwrap(), "code").unwrap()
}

fn code_exchange<'a>(code: &'a str, client: &'a str, ver: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![("grant_type", "authorization_code"), ("code", code), ("client_id", client), ("redirect_uri", CLAUDE_CB), ("code_verifier", ver)]
}

fn codes_in_file(d: &tempfile::TempDir) -> usize {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(d.path().join("mcp-auth.json")).unwrap()).unwrap();
    v["codes"].as_array().unwrap().len()
}

#[tokio::test]
async fn happy_path_end_to_end() {
    let (_d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let id = register(&st);
    let ver = verifier();
    let r = raw(app(&st), post_authorize(&auth_pairs(&id, CLAUDE_CB, &challenge_of(&ver), "a&b c"), PASS)).await;
    assert_eq!(r.status, StatusCode::FOUND);
    let loc = r.headers["location"].to_str().unwrap().to_string();
    assert!(loc.starts_with(&format!("{CLAUDE_CB}?code=")), "{loc}");
    assert_eq!(query_param(&loc, "state").unwrap(), "a&b c");
    let code = query_param(&loc, "code").unwrap();

    let t = raw(app(&st), post_token(&code_exchange(&code, &id, &ver))).await;
    assert_eq!(t.status, StatusCode::OK);
    assert_eq!(t.headers["cache-control"], "no-store");
    assert_eq!(t.headers["pragma"], "no-cache");
    let v: Value = serde_json::from_str(&t.body).unwrap();
    assert_eq!(v["token_type"], "Bearer");
    assert_eq!(v["expires_in"], 3600);
    assert!(st.store.verify_access(v["access_token"].as_str().unwrap()));

    let rt = v["refresh_token"].as_str().unwrap();
    let t2 = raw(app(&st), post_token(&[("grant_type", "refresh_token"), ("refresh_token", rt), ("client_id", &id)])).await;
    assert_eq!(t2.status, StatusCode::OK);
    let v2: Value = serde_json::from_str(&t2.body).unwrap();
    assert!(st.store.verify_access(v2["access_token"].as_str().unwrap()));
    assert_ne!(v2["refresh_token"], v["refresh_token"]);
}

#[tokio::test]
async fn consent_page_has_security_headers_and_describes_access() {
    let (_d, st) = make();
    let id = register(&st);
    let r = raw(app(&st), get_authorize(&auth_pairs(&id, CLAUDE_CB, &challenge_of(&verifier()), "s"))).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["content-security-policy"], "default-src 'none'; style-src 'unsafe-inline'; form-action 'self' https://claude.ai https://claude.com; frame-ancestors 'none'");
    assert_eq!(r.headers["x-frame-options"], "DENY");
    assert_eq!(r.headers["cache-control"], "no-store");
    assert_eq!(r.headers["referrer-policy"], "no-referrer");
    assert!(r.headers["content-type"].to_str().unwrap().starts_with("text/html"));
    assert!(r.body.contains("Claude"));
    assert!(r.body.contains("tasks"));
    assert!(r.body.contains("You will be sent back only to the address shown above."));
    assert!(r.body.contains("type=\"password\""));
    assert!(!r.body.contains("<script"));
}

#[tokio::test]
async fn wrong_passphrase_is_401_and_no_code_issued() {
    let (d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let id = register(&st);
    let r = raw(app(&st), post_authorize(&auth_pairs(&id, CLAUDE_CB, &challenge_of(&verifier()), "s"), "wrong wrong wrong")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(r.headers.get("location").is_none());
    assert!(r.body.contains("type=\"password\""));
    assert!(!r.body.contains("wrong wrong wrong"));
    assert_eq!(codes_in_file(&d), 0);
    // The failure was recorded.
    for _ in 0..4 {
        raw(app(&st), post_authorize(&auth_pairs(&id, CLAUDE_CB, &challenge_of(&verifier()), "s"), "nope nope nope")).await;
    }
    assert!(st.store.locked_out(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64));
}

#[tokio::test]
async fn lockout_returns_429_even_with_correct_passphrase() {
    let (d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let id = register(&st);
    let chal = challenge_of(&verifier());
    let p = auth_pairs(&id, CLAUDE_CB, &chal, "s");
    for _ in 0..5 {
        let r = raw(app(&st), post_authorize(&p, "nope nope nope")).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    let r = raw(app(&st), post_authorize(&p, PASS)).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(r.headers.get("location").is_none());
    assert_eq!(codes_in_file(&d), 0);
}

#[tokio::test]
async fn auth_code_replay_fails() {
    let (_d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let id = register(&st);
    let ver = verifier();
    let code = get_code(&st, &id, &challenge_of(&ver)).await;
    assert_eq!(raw(app(&st), post_token(&code_exchange(&code, &id, &ver))).await.status, StatusCode::OK);
    let r = raw(app(&st), post_token(&code_exchange(&code, &id, &ver))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(serde_json::from_str::<Value>(&r.body).unwrap(), json!({"error": "invalid_grant"}));
    assert_eq!(r.headers["cache-control"], "no-store");
    assert_eq!(r.headers["pragma"], "no-cache");
}

#[tokio::test]
async fn rotated_refresh_token_replay_fails_and_revokes_family() {
    let (_d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let id = register(&st);
    let ver = verifier();
    let code = get_code(&st, &id, &challenge_of(&ver)).await;
    let v: Value = serde_json::from_str(&raw(app(&st), post_token(&code_exchange(&code, &id, &ver))).await.body).unwrap();
    let rt1 = v["refresh_token"].as_str().unwrap().to_string();
    let t2 = raw(app(&st), post_token(&[("grant_type", "refresh_token"), ("refresh_token", &rt1), ("client_id", &id)])).await;
    let v2: Value = serde_json::from_str(&t2.body).unwrap();
    let r = raw(app(&st), post_token(&[("grant_type", "refresh_token"), ("refresh_token", &rt1), ("client_id", &id)])).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(serde_json::from_str::<Value>(&r.body).unwrap(), json!({"error": "invalid_grant"}));
    assert_eq!(r.headers["cache-control"], "no-store");
    assert!(!st.store.verify_access(v2["access_token"].as_str().unwrap()));
    let r = raw(app(&st), post_token(&[("grant_type", "refresh_token"), ("refresh_token", v2["refresh_token"].as_str().unwrap()), ("client_id", &id)])).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn wrong_code_verifier_fails() {
    let (_d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let id = register(&st);
    let code = get_code(&st, &id, &challenge_of(&verifier())).await;
    let bad = "x".repeat(50);
    let r = raw(app(&st), post_token(&code_exchange(&code, &id, &bad))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(serde_json::from_str::<Value>(&r.body).unwrap(), json!({"error": "invalid_grant"}));
    assert!(!r.body.contains("verifier"));
}

#[tokio::test]
async fn redirect_uri_mismatch_is_400_not_redirect() {
    let (d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let id = register(&st);
    let chal = challenge_of(&verifier());
    for bad in ["https://evil.example/cb", "https://claude.ai/api/mcp/auth_callback/", "https://claude.ai/api/mcp/auth_callback?x=1", ""] {
        let p = auth_pairs(&id, bad, &chal, "s");
        let g = raw(app(&st), get_authorize(&p)).await;
        assert_eq!(g.status, StatusCode::BAD_REQUEST, "{bad}");
        assert!(g.headers.get("location").is_none());
        let r = raw(app(&st), post_authorize(&p, PASS)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
        assert!(r.headers.get("location").is_none());
    }
    assert_eq!(codes_in_file(&d), 0);
}

#[tokio::test]
async fn unknown_client_is_400_not_redirect() {
    let (_d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let chal = challenge_of(&verifier());
    let p = auth_pairs("no-such-client", CLAUDE_CB, &chal, "s");
    for r in [raw(app(&st), get_authorize(&p)).await, raw(app(&st), post_authorize(&p, PASS)).await] {
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert!(r.headers.get("location").is_none());
    }
}

#[tokio::test]
async fn plain_challenge_method_rejected() {
    let (d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let id = register(&st);
    let chal = challenge_of(&verifier());
    let mut p = auth_pairs(&id, CLAUDE_CB, &chal, "s");
    p.retain(|(k, _)| *k != "code_challenge_method");
    p.push(("code_challenge_method", "plain"));
    let r = raw(app(&st), post_authorize(&p, PASS)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.headers.get("location").is_none());
    assert_eq!(raw(app(&st), get_authorize(&p)).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(codes_in_file(&d), 0);
}

#[tokio::test]
async fn bad_challenge_or_response_type_rejected() {
    let (_d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let id = register(&st);
    let good = challenge_of(&verifier());
    for chal in ["".to_string(), "short".to_string(), "a".repeat(129), format!("{}!", "a".repeat(43))] {
        let r = raw(app(&st), post_authorize(&auth_pairs(&id, CLAUDE_CB, &chal, "s"), PASS)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{chal}");
    }
    let mut p = auth_pairs(&id, CLAUDE_CB, &good, "s");
    p[0] = ("response_type", "token");
    assert_eq!(raw(app(&st), post_authorize(&p, PASS)).await.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn authorize_page_html_escapes_parameters() {
    let (_d, st) = make();
    let uri = "http://localhost:1/\"><img/src=x/onerror=1>";
    let (s, v) = {
        let body = json!({"redirect_uris": [uri], "client_name": "<b>Evil\"'&</b>"}).to_string();
        let (s, v) = register_with(&st.store, body.as_bytes(), true);
        (s, v)
    };
    assert_eq!(s, StatusCode::CREATED);
    let id = v["client_id"].as_str().unwrap();
    let chal = challenge_of(&verifier());
    let r = raw(app(&st), get_authorize(&auth_pairs(id, uri, &chal, "\"><script>alert(1)</script>"))).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(!r.body.contains("<script>"));
    assert!(!r.body.contains("<b>Evil"));
    assert!(!r.body.contains("<img"));
    assert!(r.body.contains("&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(r.body.contains("&lt;b&gt;Evil&quot;&#39;&amp;&lt;/b&gt;"));
    assert!(r.body.contains("&lt;img/src=x/onerror=1&gt;"));
}

#[tokio::test]
async fn redirect_preserves_existing_query_and_encodes_values() {
    let (_d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let uri = "http://localhost:1/cb?foo=bar";
    let (_, v) = register_with(&st.store, json!({"redirect_uris": [uri]}).to_string().as_bytes(), true);
    let id = v["client_id"].as_str().unwrap();
    let state = "x&code=evil\r\nSet-Cookie: a=b#frag";
    let r = raw(app(&st), post_authorize(&auth_pairs(id, uri, &challenge_of(&verifier()), state), PASS)).await;
    assert_eq!(r.status, StatusCode::FOUND);
    let loc = r.headers["location"].to_str().unwrap();
    assert!(loc.starts_with("http://localhost:1/cb?foo=bar&code="), "{loc}");
    assert_eq!(query_param(loc, "foo").unwrap(), "bar");
    assert_eq!(query_param(loc, "state").unwrap(), state);
    assert!(!loc.contains('#') && !loc.contains(' '));
}

#[tokio::test]
async fn token_rejects_json_content_type_and_errors_carry_no_store() {
    let (_d, st) = make();
    let id = register(&st);
    let json_req = Request::post("/token")
        .header("content-type", "application/json")
        .body(Body::from(json!({"grant_type": "refresh_token", "refresh_token": "x", "client_id": id}).to_string()))
        .unwrap();
    let cases = vec![
        (json_req, "invalid_request"),
        (post_token(&[("grant_type", "password")]), "unsupported_grant_type"),
        (post_token(&[]), "invalid_request"),
        (post_token(&[("grant_type", "authorization_code"), ("code", "c")]), "invalid_request"),
        (post_token(&[("grant_type", "refresh_token"), ("client_id", &id)]), "invalid_request"),
        (post_token(&code_exchange("bogus", &id, &verifier())), "invalid_grant"),
        (post_token(&[("grant_type", "refresh_token"), ("refresh_token", "bogus"), ("client_id", &id)]), "invalid_grant"),
    ];
    for (req, want) in cases {
        let r = raw(app(&st), req).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{want}");
        assert_eq!(serde_json::from_str::<Value>(&r.body).unwrap(), json!({"error": want}));
        assert_eq!(r.headers["cache-control"], "no-store", "{want}");
        assert_eq!(r.headers["pragma"], "no-cache", "{want}");
    }
}

#[tokio::test]
async fn oversized_bodies_are_rejected() {
    let (_d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let id = register(&st);
    let big = "a".repeat(9 * 1024);
    // Without the body limit this would be a well-formed refresh grant answered `invalid_grant`.
    let r = raw(app(&st), post_token(&[("grant_type", "refresh_token"), ("refresh_token", &big), ("client_id", &id)])).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(serde_json::from_str::<Value>(&r.body).unwrap(), json!({"error": "invalid_request"}));
    // Without the limit this valid request would reach the passphrase check (401 consent page).
    let chal = challenge_of(&verifier());
    let p = auth_pairs(&id, CLAUDE_CB, &chal, "s");
    let r = raw(app(&st), post_authorize(&p, &big)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("This authorization request is invalid."));
    assert_eq!(failures_in_file(&_d), 0);
}

fn auth_file(d: &tempfile::TempDir) -> (Vec<u8>, std::time::SystemTime) {
    let p = d.path().join("mcp-auth.json");
    (std::fs::read(&p).unwrap(), std::fs::metadata(&p).unwrap().modified().unwrap())
}

#[tokio::test]
async fn bogus_token_requests_leave_the_auth_file_untouched() {
    let (d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let id = register(&st);
    let before = auth_file(&d);
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let r = raw(app(&st), post_token(&code_exchange("no-such-code", &id, &verifier()))).await;
    assert_eq!(serde_json::from_str::<Value>(&r.body).unwrap(), json!({"error": "invalid_grant"}));
    let r = raw(app(&st), post_token(&[("grant_type", "refresh_token"), ("refresh_token", "no-such"), ("client_id", &id)])).await;
    assert_eq!(serde_json::from_str::<Value>(&r.body).unwrap(), json!({"error": "invalid_grant"}));
    assert_eq!(auth_file(&d), before);
}

#[tokio::test]
async fn expired_refresh_token_is_invalid_grant() {
    let (d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let id = register(&st);
    let ver = verifier();
    let code = get_code(&st, &id, &challenge_of(&ver)).await;
    let v: Value = serde_json::from_str(&raw(app(&st), post_token(&code_exchange(&code, &id, &ver))).await.body).unwrap();
    let rt = v["refresh_token"].as_str().unwrap().to_string();
    let path = d.path().join("mcp-auth.json");
    let mut f: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    f["tokens"][0]["refresh_expires"] = json!(1);
    std::fs::write(&path, serde_json::to_string(&f).unwrap()).unwrap();
    let r = raw(app(&st), post_token(&[("grant_type", "refresh_token"), ("refresh_token", &rt), ("client_id", &id)])).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(serde_json::from_str::<Value>(&r.body).unwrap(), json!({"error": "invalid_grant"}));
}

fn failures_in_file(d: &tempfile::TempDir) -> usize {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(d.path().join("mcp-auth.json")).unwrap()).unwrap();
    v["failures"].as_array().unwrap().len()
}

#[tokio::test]
async fn successful_approvals_never_count_toward_lockout() {
    let (d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let id = register(&st);
    let chal = challenge_of(&verifier());
    let p = auth_pairs(&id, CLAUDE_CB, &chal, "s");
    for _ in 0..6 {
        assert_eq!(raw(app(&st), post_authorize(&p, PASS)).await.status, StatusCode::FOUND);
    }
    assert_eq!(failures_in_file(&d), 0);
}

#[tokio::test]
async fn four_wrong_then_right_succeeds_and_five_wrong_then_right_is_locked() {
    let (d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let id = register(&st);
    let chal = challenge_of(&verifier());
    let p = auth_pairs(&id, CLAUDE_CB, &chal, "s");
    for _ in 0..4 {
        assert_eq!(raw(app(&st), post_authorize(&p, "nope nope nope")).await.status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(raw(app(&st), post_authorize(&p, PASS)).await.status, StatusCode::FOUND);
    assert_eq!(failures_in_file(&d), 4);
    assert_eq!(raw(app(&st), post_authorize(&p, "nope nope nope")).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(raw(app(&st), post_authorize(&p, PASS)).await.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn refresh_with_wrong_client_id_fails_and_token_still_works() {
    let (_d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let id = register(&st);
    let other = register(&st);
    let ver = verifier();
    let code = get_code(&st, &id, &challenge_of(&ver)).await;
    let v: Value = serde_json::from_str(&raw(app(&st), post_token(&code_exchange(&code, &id, &ver))).await.body).unwrap();
    let rt = v["refresh_token"].as_str().unwrap();
    let r = raw(app(&st), post_token(&[("grant_type", "refresh_token"), ("refresh_token", rt), ("client_id", &other)])).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(serde_json::from_str::<Value>(&r.body).unwrap(), json!({"error": "invalid_grant"}));
    let ok = raw(app(&st), post_token(&[("grant_type", "refresh_token"), ("refresh_token", rt), ("client_id", &id)])).await;
    assert_eq!(ok.status, StatusCode::OK);
}

#[tokio::test]
async fn rerendered_401_page_escapes_hidden_fields() {
    let (_d, st) = make();
    st.store.set_passphrase(PASS).unwrap();
    let id = register(&st);
    let chal = challenge_of(&verifier());
    let r = raw(app(&st), post_authorize(&auth_pairs(&id, CLAUDE_CB, &chal, "\"><script>alert(1)</script>"), "nope nope nope")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(!r.body.contains("<script>"));
    assert!(r.body.contains("value=\"&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;\""));
}

// ---------------------------------------------------------------------------
// Listener: bearer check, host check, isolation, startup gating
// ---------------------------------------------------------------------------

const PUBLIC_HOST: &str = "omarchy.tail431c5d.ts.net";

fn listener(st: &Arc<McpState>) -> Router {
    task::mcp::router(st.clone())
}

fn mcp_req(method: &str, uri: &str, token: Option<&str>, body: &str) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri).header("host", PUBLIC_HOST).header("content-type", "application/json");
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    b.body(Body::from(body.to_string())).unwrap()
}

/// Runs the OAuth store flow directly and returns a live access token.
fn mint_token(st: &Arc<McpState>) -> String {
    let id = register(st);
    let ver = verifier();
    let code = st.store.issue_code(&id, CLAUDE_CB, &challenge_of(&ver)).unwrap();
    st.store.redeem_code(&code, &id, CLAUDE_CB, &ver).unwrap().access_token
}

const LIST: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;

#[tokio::test]
async fn mcp_without_token_is_401_with_resource_metadata_header() {
    let (_d, st) = make();
    let r = raw(listener(&st), mcp_req("POST", "/mcp", None, LIST)).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        r.headers["www-authenticate"],
        format!("Bearer resource_metadata=\"{PUBLIC}/.well-known/oauth-protected-resource\"").as_str()
    );
    assert_eq!(r.headers["cache-control"], "no-store");
}

#[tokio::test]
async fn resource_metadata_header_has_no_double_slash_for_trailing_slash_url() {
    let (d, st) = make();
    let st2 = Arc::new(McpState {
        store: Store::open(&d.path().join("mcp-auth.json")),
        public_url: format!("{PUBLIC}/"),
        inner: router(AppState {
            db_path: d.path().join("tasks.db"),
            notes_dir: d.path().join("Notes"),
            write_lock: Arc::new(tokio::sync::Mutex::new(())),
            change_tx: tokio::sync::broadcast::channel(16).0,
            update: st.app.update.clone(),
        }),
        app: st.app.clone(),
    });
    let r = raw(listener(&st2), mcp_req("POST", "/mcp", None, LIST)).await;
    assert_eq!(r.headers["www-authenticate"], format!("Bearer resource_metadata=\"{PUBLIC}/.well-known/oauth-protected-resource\"").as_str());
}

#[tokio::test]
async fn malformed_bearer_forms_are_401() {
    let (_d, st) = make();
    let tok = mint_token(&st);
    for value in [
        tok.clone(),                      // no scheme
        format!("Basic {tok}"),           // wrong scheme
        "Bearer".to_string(),             // no token
        "Bearer ".to_string(),            // empty token
        format!("Bearer {tok} extra"),    // trailing junk
        format!("Bearer  {tok}"),         // double space
        "Bearer not-a-real-token".to_string(), // unknown
    ] {
        let req = Request::post("/mcp").header("host", PUBLIC_HOST).header("authorization", value.clone()).body(Body::from(LIST)).unwrap();
        let r = raw(listener(&st), req).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{value}");
        assert!(r.headers.contains_key("www-authenticate"), "{value}");
    }
}

#[tokio::test]
async fn revoked_token_is_401() {
    let (_d, st) = make();
    let tok = mint_token(&st);
    assert_eq!(raw(listener(&st), mcp_req("POST", "/mcp", Some(&tok), LIST)).await.status, StatusCode::OK);
    st.store.revoke_all().unwrap();
    assert_eq!(raw(listener(&st), mcp_req("POST", "/mcp", Some(&tok), LIST)).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn expired_token_is_401() {
    let (d, st) = make();
    let tok = mint_token(&st);
    // Age the stored token by rewriting its expiry in the auth file (no production test hook needed).
    let path = d.path().join("mcp-auth.json");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    v["tokens"][0]["access_expires"] = json!(1);
    std::fs::write(&path, serde_json::to_string(&v).unwrap()).unwrap();
    assert!(!st.store.verify_access(&tok));
    assert_eq!(raw(listener(&st), mcp_req("POST", "/mcp", Some(&tok), LIST)).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn unreadable_store_denies() {
    let (d, st) = make();
    let tok = mint_token(&st);
    std::fs::write(d.path().join("mcp-auth.json"), "{ not json").unwrap();
    assert_eq!(raw(listener(&st), mcp_req("POST", "/mcp", Some(&tok), LIST)).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn valid_token_can_call_tools_list() {
    let (_d, st) = make();
    let tok = mint_token(&st);
    let r = raw(listener(&st), mcp_req("POST", "/mcp", Some(&tok), LIST)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["content-type"], "application/json");
    assert_eq!(r.headers["cache-control"], "no-store");
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["id"], 1);
    assert!(v["result"]["tools"].as_array().unwrap().len() >= 10);
}

#[tokio::test]
async fn notification_returns_202_empty() {
    let (_d, st) = make();
    let tok = mint_token(&st);
    let r = raw(listener(&st), mcp_req("POST", "/mcp", Some(&tok), r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)).await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    assert_eq!(r.body, "");
    assert_eq!(r.headers["cache-control"], "no-store");
}

#[tokio::test]
async fn client_response_message_without_method_returns_202() {
    let (_d, st) = make();
    let tok = mint_token(&st);
    for body in [r#"{"jsonrpc":"2.0","id":7,"result":{}}"#, r#"{"jsonrpc":"2.0","id":7,"error":{"code":-1,"message":"x"}}"#] {
        let r = raw(listener(&st), mcp_req("POST", "/mcp", Some(&tok), body)).await;
        assert_eq!(r.status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(r.body, "");
    }
}

#[tokio::test]
async fn malformed_json_is_200_parse_error_and_batches_are_rejected() {
    let (_d, st) = make();
    let tok = mint_token(&st);
    let r = raw(listener(&st), mcp_req("POST", "/mcp", Some(&tok), "{nope")).await;
    assert_eq!(r.status, StatusCode::OK);
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["error"]["code"], -32700);
    assert_eq!(v["id"], Value::Null);

    let r = raw(listener(&st), mcp_req("POST", "/mcp", Some(&tok), &format!("[{LIST}]"))).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(serde_json::from_str::<Value>(&r.body).unwrap()["error"]["code"], -32600);
}

#[tokio::test]
async fn get_and_delete_mcp_are_405_with_allow_post() {
    let (_d, st) = make();
    let tok = mint_token(&st);
    for m in ["GET", "DELETE", "PUT"] {
        let r = raw(listener(&st), mcp_req(m, "/mcp", Some(&tok), "")).await;
        assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED, "{m}");
        assert_eq!(r.headers["allow"], "POST", "{m}");
        assert_eq!(r.headers["cache-control"], "no-store", "{m}");
    }
}

#[tokio::test]
async fn oversized_mcp_body_is_rejected() {
    let (_d, st) = make();
    let tok = mint_token(&st);
    let big = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"ping","params":{{"pad":"{}"}}}}"#, "a".repeat(1024 * 1024 + 10));
    let r = raw(listener(&st), mcp_req("POST", "/mcp", Some(&tok), &big)).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn api_paths_are_404_on_mcp_port() {
    let (_d, st) = make();
    let tok = mint_token(&st);
    for token in [None, Some(tok.as_str())] {
        for (m, p) in [
            ("GET", "/api/tasks"),
            ("GET", "/api/version"),
            ("GET", "/"),
            ("GET", "/index.html"),
            ("GET", "/assets/app.js"),
            ("DELETE", "/api/tasks/1"),
            ("POST", "/api/tasks"),
            ("GET", "/mcp/"),
            ("GET", "/%2e%2e/etc/passwd"),
        ] {
            let r = raw(listener(&st), mcp_req(m, p, token, "{}")).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{m} {p} token={}", token.is_some());
            assert!(!r.body.contains("<html") && !r.body.contains("\"tasks\""), "{m} {p}");
        }
    }
}

#[tokio::test]
async fn wrong_host_header_is_403_on_every_route() {
    let (_d, st) = make();
    let tok = mint_token(&st);
    let routes = [
        ("POST", "/mcp"),
        ("GET", "/mcp"),
        ("GET", "/.well-known/oauth-protected-resource"),
        ("GET", "/.well-known/oauth-authorization-server"),
        ("POST", "/register"),
        ("GET", "/authorize"),
        ("POST", "/token"),
        ("GET", "/api/tasks"),
        ("GET", "/"),
    ];
    for (m, p) in routes {
        for host in [Some("evil.example"), Some("127.0.0.1"), Some("localhost:4289"), None] {
            let mut b = Request::builder().method(m).uri(p).header("authorization", format!("Bearer {tok}"));
            if let Some(h) = host {
                b = b.header("host", h);
            }
            let r = raw(listener(&st), b.body(Body::from("{}")).unwrap()).await;
            assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {p} host={host:?}");
        }
    }
    // Port and case are ignored.
    for host in [PUBLIC_HOST.to_string(), format!("{PUBLIC_HOST}:8443"), PUBLIC_HOST.to_uppercase(), format!("{PUBLIC_HOST}:1")] {
        let req = Request::get("/.well-known/oauth-protected-resource").header("host", host.as_str()).body(Body::empty()).unwrap();
        assert_eq!(raw(listener(&st), req).await.status, StatusCode::OK, "{host}");
    }
    // A host that merely contains or extends the real one is refused.
    for host in [format!("x{PUBLIC_HOST}"), format!("{PUBLIC_HOST}.evil.example"), format!("evil.example:{PUBLIC_HOST}")] {
        let req = Request::get("/.well-known/oauth-protected-resource").header("host", host.as_str()).body(Body::empty()).unwrap();
        assert_eq!(raw(listener(&st), req).await.status, StatusCode::FORBIDDEN, "{host}");
    }
}

fn app_state(dir: &tempfile::TempDir) -> AppState {
    AppState {
        db_path: dir.path().join("tasks.db"),
        notes_dir: dir.path().join("Notes"),
        write_lock: Arc::new(tokio::sync::Mutex::new(())),
        change_tx: tokio::sync::broadcast::channel(16).0,
        update: Arc::new(task::update_state::UpdateState::new("http://127.0.0.1:1".into(), "/nonexistent/task".into(), false)),
    }
}

#[tokio::test]
async fn listener_not_started_without_public_url_or_passphrase() {
    let dir = tempfile::tempdir().unwrap();
    let store_path = dir.path().join("mcp-auth.json");
    // No URL, no passphrase.
    assert!(task::mcp::serve_with(app_state(&dir), store_path.clone(), None, 0).await.unwrap().is_none());
    // URL but no passphrase.
    assert!(task::mcp::serve_with(app_state(&dir), store_path.clone(), Some(PUBLIC.into()), 0).await.unwrap().is_none());
    // Passphrase but no URL.
    Store::open(&store_path).set_passphrase(PASS).unwrap();
    assert!(task::mcp::serve_with(app_state(&dir), store_path.clone(), None, 0).await.unwrap().is_none());
    assert!(task::mcp::serve_with(app_state(&dir), store_path, Some("  ".into()), 0).await.unwrap().is_none());
}

#[tokio::test]
async fn http_public_url_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store_path = dir.path().join("mcp-auth.json");
    Store::open(&store_path).set_passphrase(PASS).unwrap();
    for url in ["http://omarchy.example", "ftp://x", "omarchy.example"] {
        assert!(task::mcp::serve_with(app_state(&dir), store_path.clone(), Some(url.into()), 0).await.unwrap().is_none(), "{url}");
    }
}

#[tokio::test]
async fn end_to_end_over_a_real_socket_adds_a_task() {
    let dir = tempfile::tempdir().unwrap();
    let store_path = dir.path().join("mcp-auth.json");
    Store::open(&store_path).set_passphrase(PASS).unwrap();
    let app = app_state(&dir);
    let db_path = app.db_path.clone();
    let (_handle, addr) = task::mcp::serve_with(app, store_path, Some(PUBLIC.into()), 0).await.unwrap().expect("started");
    assert!(addr.ip().is_loopback());
    let base = format!("http://{addr}");
    let c = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let host = "omarchy.tail431c5d.ts.net:8443";

    // Wrong host over the real socket.
    assert_eq!(c.get(format!("{base}/.well-known/oauth-protected-resource")).send().await.unwrap().status(), 403);

    let reg: Value = c
        .post(format!("{base}/register"))
        .header("host", host)
        .header("content-type", "application/json")
        .body(json!({"redirect_uris": [CLAUDE_CB], "client_name": "t"}).to_string())
        .send().await.unwrap().json().await.unwrap();
    let id = reg["client_id"].as_str().unwrap().to_string();
    let ver = verifier();
    let chal = challenge_of(&ver);
    let mut pairs = auth_pairs(&id, CLAUDE_CB, &chal, "st");
    pairs.push(("passphrase", PASS));
    let r = c.post(format!("{base}/authorize")).header("host", host).header("content-type", "application/x-www-form-urlencoded").body(form(&pairs)).send().await.unwrap();
    assert_eq!(r.status(), 302);
    let code = query_param(r.headers()["location"].to_str().unwrap(), "code").unwrap();
    let tok: Value = c
        .post(format!("{base}/token"))
        .header("host", host)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form(&code_exchange(&code, &id, &ver)))
        .send().await.unwrap().json().await.unwrap();
    let access = tok["access_token"].as_str().unwrap();

    let call: Value = c
        .post(format!("{base}/mcp"))
        .header("host", host)
        .header("authorization", format!("Bearer {access}"))
        .header("content-type", "application/json")
        .body(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"add_task","arguments":{"title":"from the mcp socket"}}}).to_string())
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(call["result"]["isError"], false, "{call}");

    let file = task::db::load(&db_path).unwrap();
    assert!(file.tasks.iter().any(|t| t.title == "from the mcp socket"));
}

#[tokio::test]
async fn unauthenticated_or_bad_token_add_task_is_401_and_creates_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store_path = dir.path().join("mcp-auth.json");
    Store::open(&store_path).set_passphrase(PASS).unwrap();
    let app = app_state(&dir);
    let db_path = app.db_path.clone();
    let (_handle, addr) = task::mcp::serve_with(app, store_path, Some(PUBLIC.into()), 0).await.unwrap().expect("started");
    let base = format!("http://{addr}");
    let c = reqwest::Client::new();
    let host = "omarchy.tail431c5d.ts.net:8443";
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"add_task","arguments":{"title":"must not exist"}}}).to_string();
    for auth in [None, Some("Bearer not-a-real-token")] {
        let mut rb = c.post(format!("{base}/mcp")).header("host", host).header("content-type", "application/json").body(body.clone());
        if let Some(a) = auth {
            rb = rb.header("authorization", a);
        }
        assert_eq!(rb.send().await.unwrap().status(), 401, "{auth:?}");
    }
    if db_path.exists() {
        let file = task::db::load(&db_path).unwrap();
        assert!(!file.tasks.iter().any(|t| t.title == "must not exist"));
    }
}
