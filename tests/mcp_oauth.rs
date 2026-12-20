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
