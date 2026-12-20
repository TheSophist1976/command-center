use axum::Router;
use serde_json::{Value, json};
use std::sync::Arc;
use task::mcp::rpc::handle_rpc;
use task::server::{AppState, router};

fn make() -> (tempfile::TempDir, Router, AppState) {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState {
        db_path: dir.path().join("tasks.db"),
        notes_dir: dir.path().join("Notes"),
        write_lock: Arc::new(tokio::sync::Mutex::new(())),
        change_tx: tokio::sync::broadcast::channel(16).0,
        update: Arc::new(task::update_state::UpdateState::new("http://127.0.0.1:1".into(), "/nonexistent/task".into(), false)),
    };
    let inner = router(AppState {
        db_path: state.db_path.clone(),
        notes_dir: state.notes_dir.clone(),
        write_lock: state.write_lock.clone(),
        change_tx: state.change_tx.clone(),
        update: state.update.clone(),
    });
    (dir, inner, state)
}

async fn rpc(inner: &Router, state: &AppState, body: Value) -> Value {
    handle_rpc(inner, state, body).await.expect("a response")
}

/// Calls a tool; returns (isError, parsed JSON of the text content or the raw text).
async fn call(inner: &Router, state: &AppState, name: &str, args: Value) -> (bool, Value) {
    let r = rpc(inner, state, json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}})).await;
    assert!(r.get("error").is_none(), "protocol error: {r}");
    let res = &r["result"];
    let text = res["content"][0]["text"].as_str().unwrap();
    let v = serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()));
    (res["isError"].as_bool().unwrap(), v)
}

#[tokio::test]
async fn tools_list_has_exactly_the_agreed_tools() {
    let (_d, inner, state) = make();
    let r = rpc(&inner, &state, json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})).await;
    let mut names: Vec<String> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    names.sort();
    let mut want = vec![
        "list_tasks", "get_task", "next_tasks", "thread_show", "list_notes", "list_projects", "list_people", "service_runs",
        "add_task", "edit_task", "complete_task", "reopen_task", "thread_post", "append_note", "service_pause", "service_resume",
    ];
    want.sort();
    assert_eq!(names, want);
    for t in r["result"]["tools"].as_array().unwrap() {
        assert!(t["inputSchema"].is_object() && t["description"].is_string());
        assert_eq!(t["annotations"]["destructiveHint"], json!(false));
    }
}

#[tokio::test]
async fn initialize_echoes_supported_protocol_version() {
    let (_d, inner, state) = make();
    for (ask, want) in [("2025-03-26", "2025-03-26"), ("2025-06-18", "2025-06-18"), ("2025-11-25", "2025-11-25"), ("1999-01-01", "2025-06-18")] {
        let r = rpc(&inner, &state, json!({"jsonrpc":"2.0","id":7,"method":"initialize","params":{"protocolVersion":ask}})).await;
        assert_eq!(r["id"], json!(7));
        assert_eq!(r["result"]["protocolVersion"], json!(want));
        assert!(r["result"]["capabilities"]["tools"].is_object());
        assert!(r["result"]["serverInfo"]["name"].is_string());
    }
}

#[tokio::test]
async fn notification_gets_no_response() {
    let (_d, inner, state) = make();
    assert!(handle_rpc(&inner, &state, json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await.is_none());
    let r = rpc(&inner, &state, json!({"jsonrpc":"2.0","id":2,"method":"ping"})).await;
    assert_eq!(r["result"], json!({}));
}

#[tokio::test]
async fn unknown_method_is_jsonrpc_error() {
    let (_d, inner, state) = make();
    let r = rpc(&inner, &state, json!({"jsonrpc":"2.0","id":3,"method":"nope"})).await;
    assert_eq!(r["error"]["code"], json!(-32601));
    let r = rpc(&inner, &state, json!([1, 2])).await;
    assert_eq!(r["error"]["code"], json!(-32600));
    let r = rpc(&inner, &state, json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"delete_task","arguments":{"id":1}}})).await;
    assert_eq!(r["error"]["code"], json!(-32602));
}

#[tokio::test]
async fn add_task_then_list_and_get() {
    let (_d, inner, state) = make();
    let (err, added) = call(&inner, &state, "add_task", json!({"title":"Write report","priority":"high","tags":"work"})).await;
    assert!(!err, "{added}");
    let id = added["id"].as_u64().unwrap();
    let (_, list) = call(&inner, &state, "list_tasks", json!({"tag":"work"})).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["title"], json!("Write report"));
    let (_, list) = call(&inner, &state, "list_tasks", json!({"tag":"other"})).await;
    assert!(list.as_array().unwrap().is_empty());
    let (err, got) = call(&inner, &state, "get_task", json!({"id": id})).await;
    assert!(!err);
    assert_eq!(got["title"], json!("Write report"));
    let (err, missing) = call(&inner, &state, "get_task", json!({"id": 999})).await;
    assert!(err);
    assert!(missing.as_str().unwrap().contains("not found"));
}

#[tokio::test]
async fn edit_task_sets_work_status() {
    let (_d, inner, state) = make();
    let (_, added) = call(&inner, &state, "add_task", json!({"title":"T"})).await;
    let id = added["id"].as_u64().unwrap();
    let (err, edited) = call(&inner, &state, "edit_task", json!({"id": id, "work_status": "in-progress", "title": "T2"})).await;
    assert!(!err, "{edited}");
    assert_eq!(edited["title"], json!("T2"));
    let (_, got) = call(&inner, &state, "get_task", json!({"id": id})).await;
    assert_eq!(got["work_status"], json!("in-progress"));
}

#[tokio::test]
async fn complete_task_marks_done_and_reports_next_occurrence_for_recurring() {
    let (_d, inner, state) = make();
    let (_, plain) = call(&inner, &state, "add_task", json!({"title":"once"})).await;
    let pid = plain["id"].as_u64().unwrap();
    let (err, done) = call(&inner, &state, "complete_task", json!({"id": pid})).await;
    assert!(!err, "{done}");
    assert_eq!(done["completed"]["status"], json!("done"));
    assert!(done["spawned"].is_null());

    let (_, rec) = call(&inner, &state, "add_task", json!({"title":"weekly","due":"2030-01-01"})).await;
    let rid = rec["id"].as_u64().unwrap();
    let (err, e) = call(&inner, &state, "edit_task", json!({"id": rid, "recurrence": "weekly"})).await;
    assert!(!err, "{e}");
    let (err, done) = call(&inner, &state, "complete_task", json!({"id": rid})).await;
    assert!(!err, "{done}");
    assert_eq!(done["completed"]["status"], json!("done"));
    assert!(done["spawned"]["id"].as_u64().unwrap() != rid, "{done}");
    assert_eq!(done["spawned"]["status"], json!("open"));
}

#[tokio::test]
async fn refused_lifecycle_move_is_tool_error_not_protocol_error() {
    let (_d, inner, state) = make();
    let (_, added) = call(&inner, &state, "add_task", json!({"title":"open one"})).await;
    let id = added["id"].as_u64().unwrap();
    let (err, text) = call(&inner, &state, "reopen_task", json!({"id": id})).await;
    assert!(err);
    assert!(!text.as_str().unwrap().is_empty());
}

#[tokio::test]
async fn thread_post_message_appears_in_thread_show() {
    let (_d, inner, state) = make();
    let (_, added) = call(&inner, &state, "add_task", json!({"title":"talk","agent":"CommandCenter"})).await;
    let id = added["id"].as_u64().unwrap();
    let (err, posted) = call(&inner, &state, "thread_post", json!({"id": id, "kind": "message", "text": "hello from duet"})).await;
    assert!(!err, "{posted}");
    let (err, shown) = call(&inner, &state, "thread_show", json!({"id": id})).await;
    assert!(!err, "{shown}");
    assert!(shown.to_string().contains("hello from duet"), "{shown}");
}

#[tokio::test]
async fn append_note_requires_linked_slug() {
    let (_d, inner, state) = make();
    let (_, a) = call(&inner, &state, "add_task", json!({"title":"with note"})).await;
    let (_, b) = call(&inner, &state, "add_task", json!({"title":"other"})).await;
    let (a, b) = (a["id"].as_u64().unwrap(), b["id"].as_u64().unwrap());
    // Link a note to task `a` via the web API.
    let req = axum::http::Request::builder()
        .method("POST").uri(format!("/api/tasks/{a}/notes")).header("host", "127.0.0.1").header("content-type", "application/json")
        .body(axum::body::Body::from(json!({"title":"Scratch"}).to_string())).unwrap();
    let resp = tower::ServiceExt::oneshot(inner.clone(), req).await.unwrap();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let slug = serde_json::from_slice::<Value>(&bytes).unwrap()["slug"].as_str().unwrap().to_string();

    let (err, out) = call(&inner, &state, "append_note", json!({"id": a, "slug": slug, "text": "first line"})).await;
    assert!(!err, "{out}");
    let (err, out) = call(&inner, &state, "append_note", json!({"id": a, "slug": slug, "text": "second line"})).await;
    assert!(!err, "{out}");
    let (_, notes) = call(&inner, &state, "list_notes", json!({"id": a})).await;
    let body = notes[0]["body"].as_str().unwrap();
    assert!(body.contains("first line\n\nsecond line"), "{body:?}");

    let (err, out) = call(&inner, &state, "append_note", json!({"id": b, "slug": slug, "text": "nope"})).await;
    assert!(err);
    assert!(out.as_str().unwrap().contains("not linked"), "{out}");
}

#[tokio::test]
async fn next_tasks_matches_cli_json_shape() {
    let (_d, inner, state) = make();
    call(&inner, &state, "add_task", json!({"title":"for agent","agent":"CommandCenter"})).await;
    let (err, q) = call(&inner, &state, "next_tasks", json!({"agent":"CommandCenter","limit":5})).await;
    assert!(!err, "{q}");
    let cli = task::commands::next(&state.db_path, &state.notes_dir, task::commands::NextArgs { agent: "CommandCenter".into(), limit: Some(5), json: true }).unwrap();
    assert_eq!(q, serde_json::from_str::<Value>(&cli).unwrap());
    for k in ["agent", "instructions", "memory", "people", "tasks"] {
        assert!(q.get(k).is_some(), "missing {k}");
    }
    assert_eq!(q["tasks"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn add_and_edit_task_reject_instructions_and_kind() {
    let (_d, inner, state) = make();
    let r = rpc(&inner, &state, json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})).await;
    for t in r["result"]["tools"].as_array().unwrap() {
        if t["name"] == "add_task" || t["name"] == "edit_task" {
            let props = t["inputSchema"]["properties"].as_object().unwrap();
            assert!(!props.contains_key("instructions") && !props.contains_key("kind"), "{}", t["name"]);
            assert!(props.contains_key("agent") && props.contains_key("delegate"));
        }
    }
    for field in ["instructions", "kind"] {
        let val = if field == "kind" { "service" } else { "do something" };
        let (err, msg) = call(&inner, &state, "add_task", json!({"title":"nope", field: val})).await;
        assert!(err, "add_task with {field}");
        assert!(msg.as_str().unwrap().contains(field), "{msg}");
        let (_, listed) = call(&inner, &state, "list_tasks", json!({})).await;
        assert!(listed.as_array().unwrap().iter().all(|t| t["title"] != "nope"));

        let (_, added) = call(&inner, &state, "add_task", json!({"title":"plain"})).await;
        let id = added["id"].as_u64().unwrap();
        let (err, msg) = call(&inner, &state, "edit_task", json!({"id": id, field: val})).await;
        assert!(err, "edit_task with {field}");
        assert!(msg.as_str().unwrap().contains(field), "{msg}");
        let (_, got) = call(&inner, &state, "get_task", json!({"id": id})).await;
        assert!(got["instructions"].is_null() || got["instructions"] == "", "{got}");
        let (_, listed) = call(&inner, &state, "list_tasks", json!({})).await;
        assert!(listed.as_array().unwrap().iter().any(|t| t["id"] == json!(id)), "still a normal task");
    }
    // agent and delegate remain allowed.
    let (err, out) = call(&inner, &state, "add_task", json!({"title":"ok","agent":"CommandCenter"})).await;
    assert!(!err, "{out}");
}
