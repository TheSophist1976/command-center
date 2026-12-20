//! The MCP tool table and dispatch. Tools run by sending in-process requests to the
//! web-UI router, so lifecycle rules, validation and the write lock are reused.

use crate::server::AppState;
use axum::Router;
use axum::body::Body;
use axum::http::Request;
use serde_json::{Map, Value, json};
use tower::ServiceExt;

/// (name, description, properties, required, read_only)
type ToolDef = (&'static str, &'static str, Value, &'static [&'static str], bool);

fn defs() -> Vec<ToolDef> {
    let s = |d: &str| json!({ "type": "string", "description": d });
    let id = || json!({ "type": "integer", "description": "Task id" });
    let task_fields = || json!({
        "title": s("Title"),
        "priority": s("high, medium or low"),
        "due": s("Due date, YYYY-MM-DD (empty string clears on edit)"),
        "project": s("Project name"),
        "tags": s("Comma-separated tags"),
        "agent": s("Agent profile to assign the task to"),
        "description": s("Description (markdown)"),
        "quadrant": s("Eisenhower quadrant (empty string clears on edit)"),
        "delegate": s("Person the task is delegated to (empty string clears on edit)"),
        "follow_up": s("Follow-up date, YYYY-MM-DD (empty string clears on edit)"),
    });
    let mut add = task_fields();
    add.as_object_mut().unwrap().remove("title");
    let mut add_props = json!({ "title": s("Title") });
    add_props.as_object_mut().unwrap().extend(add.as_object().unwrap().clone());
    let mut edit_props = json!({ "id": id() });
    edit_props.as_object_mut().unwrap().extend(task_fields().as_object().unwrap().clone());
    edit_props.as_object_mut().unwrap().extend(json!({
        "effort": s("Effort estimate"),
        "work_status": s("Work status the agent or human is in, todo, in-progress, waiting-for-review, changes-requested, needs-input or failing; the lifecycle may refuse moves a human cannot make"),
        "recurrence": s("Recurrence pattern, e.g. weekly"),
    }).as_object().unwrap().clone());

    vec![
        ("list_tasks", "List tasks, optionally filtered.", json!({
            "status": s("open or done"), "agent": s("Agent profile"), "project": s("Project name"),
            "tag": s("Tag"), "due_before": s("YYYY-MM-DD"),
        }), &[], true),
        ("get_task", "Get one task with its lifecycle state and allowed actions.", json!({ "id": id() }), &["id"], true),
        ("next_tasks", "The work queue for an agent (instructions, memory, people and tasks to work); same output as `task next --json`.",
            json!({ "agent": s("Agent profile name"), "limit": { "type": "integer", "description": "Maximum tasks" } }), &["agent"], true),
        ("thread_show", "The conversation thread on a task.", json!({ "id": id() }), &["id"], true),
        ("list_notes", "Notes linked to a task, newest first, with their bodies.", json!({ "id": id() }), &["id"], true),
        ("list_projects", "List projects.", json!({ "include_archived": { "type": "boolean" } }), &[], true),
        ("list_people", "List people.", json!({}), &[], true),
        ("service_runs", "Recorded runs of a service task.", json!({ "id": id() }), &["id"], true),
        ("add_task", "Add a task.", add_props, &["title"], false),
        ("edit_task", "Edit a task; only the fields given change. Work status is changed here too, via `work_status`.", edit_props, &["id"], false),
        ("complete_task", "Mark a task done. A recurring task reports the next occurrence in `spawned`.", json!({ "id": id() }), &["id"], false),
        ("reopen_task", "Reopen a done task.", json!({ "id": id() }), &["id"], false),
        ("thread_post", "Post to a task's conversation as the human.", json!({
            "id": id(),
            "kind": { "type": "string", "enum": ["answer", "feedback", "message", "approve"] },
            "text": s("Message text (may be empty for approve)"),
        }), &["id", "kind"], false),
        ("append_note", "Append text to a note linked to a task.", json!({
            "id": id(), "slug": s("Note slug, as listed by list_notes"), "text": s("Text to append"),
        }), &["id", "slug", "text"], false),
        ("service_pause", "Pause a service.", json!({ "id": id() }), &["id"], false),
        ("service_resume", "Resume a paused service.", json!({ "id": id() }), &["id"], false),
    ]
}

pub fn tool_list() -> Vec<Value> {
    defs()
        .into_iter()
        .map(|(name, description, props, required, read_only)| {
            json!({
                "name": name,
                "description": description,
                "inputSchema": { "type": "object", "properties": props, "required": required },
                "annotations": { "readOnlyHint": read_only, "destructiveHint": false },
            })
        })
        .collect()
}

fn result(text: String, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn id_of(args: &Value) -> Result<u64, String> {
    args.get("id").and_then(Value::as_u64).ok_or_else(|| "Missing or invalid argument: id".to_string())
}

fn str_of<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| format!("Missing or invalid argument: {}", key))
}

/// One in-process request to the web API. Non-2xx becomes `Err(inner error text)`.
async fn send(inner: &Router, method: &str, uri: &str, body: Option<Value>) -> Result<Value, String> {
    let mut req = Request::builder().method(method).uri(uri).header("host", "127.0.0.1");
    let body = match body {
        Some(b) => {
            req = req.header("content-type", "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let resp = inner.clone().oneshot(req.body(body).map_err(|e| e.to_string())?).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.map_err(|e| e.to_string())?;
    let value: Value = if bytes.is_empty() {
        json!({ "ok": true })
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    if status.is_success() {
        Ok(value)
    } else {
        Err(value.get("error").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| {
            format!("Request failed ({})", status.canonical_reason().unwrap_or(status.as_str()))
        }))
    }
}

fn query(args: &Value, keys: &[&str]) -> String {
    let parts: Vec<String> = keys
        .iter()
        .filter_map(|k| {
            let v = args.get(*k)?;
            let v = v.as_str().map(str::to_string).or_else(|| v.as_bool().map(|b| b.to_string()))?;
            Some(format!("{}={}", k, encode(&v)))
        })
        .collect();
    if parts.is_empty() { String::new() } else { format!("?{}", parts.join("&")) }
}

/// Fields a remote connector may never set: agents run `instructions` headlessly on this
/// machine, and `kind` creates or converts services (scheduled agent jobs).
const FORBIDDEN_TASK_FIELDS: [&str; 2] = ["instructions", "kind"];

fn reject_forbidden(args: &Value) -> Result<(), String> {
    for f in FORBIDDEN_TASK_FIELDS {
        if args.get(f).is_some() {
            return Err(format!(
                "The `{}` field is not available over MCP: tasks assigned to agents run on the user's machine, so instructions and service creation can only be set from the web UI or CLI.",
                f
            ));
        }
    }
    Ok(())
}

/// Everything in `args` except `id`, as a JSON object body.
fn body_without_id(args: &Value) -> Value {
    let mut m: Map<String, Value> = args.as_object().cloned().unwrap_or_default();
    m.remove("id");
    Value::Object(m)
}

async fn append_note(inner: &Router, args: &Value) -> Result<Value, String> {
    let id = id_of(args)?;
    let slug = str_of(args, "slug")?;
    let text = str_of(args, "text")?;
    let notes = send(inner, "GET", &format!("/api/tasks/{}/notes", id), None).await?;
    let note = notes
        .as_array()
        .and_then(|a| a.iter().find(|n| n["slug"] == slug))
        .ok_or_else(|| format!("Note '{}' is not linked to task {}", slug, id))?;
    let existing = note["body"].as_str().unwrap_or("").trim_end();
    let body = if existing.is_empty() { text.to_string() } else { format!("{}\n\n{}", existing, text) };
    send(inner, "PUT", &format!("/api/notes/{}", encode(slug)), Some(json!({ "body": body }))).await
}

fn next_tasks(state: &AppState, args: &Value) -> Result<Value, String> {
    let agent = str_of(args, "agent")?.to_string();
    let limit = args.get("limit").and_then(Value::as_u64).map(|n| n as usize);
    let out = crate::commands::next(&state.db_path, &state.notes_dir, crate::commands::NextArgs { agent, limit, json: true })
        .map_err(|(_, e)| e)?;
    serde_json::from_str(&out).map_err(|e| e.to_string())
}

async fn dispatch(inner: &Router, state: &AppState, name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "list_tasks" => send(inner, "GET", &format!("/api/tasks{}", query(args, &["status", "agent", "project", "tag", "due_before"])), None).await,
        "get_task" => send(inner, "GET", &format!("/api/tasks/{}", id_of(args)?), None).await,
        "next_tasks" => next_tasks(state, args),
        "thread_show" => send(inner, "GET", &format!("/api/tasks/{}/thread", id_of(args)?), None).await,
        "list_notes" => send(inner, "GET", &format!("/api/tasks/{}/notes", id_of(args)?), None).await,
        "list_projects" => send(inner, "GET", &format!("/api/projects{}", query(args, &["include_archived"])), None).await,
        "list_people" => send(inner, "GET", "/api/people", None).await,
        "service_runs" => send(inner, "GET", &format!("/api/services/{}/runs", id_of(args)?), None).await,
        "add_task" => {
            reject_forbidden(args)?;
            send(inner, "POST", "/api/tasks", Some(args.clone())).await
        }
        "edit_task" => {
            reject_forbidden(args)?;
            send(inner, "PATCH", &format!("/api/tasks/{}", id_of(args)?), Some(body_without_id(args))).await
        }
        "complete_task" => send(inner, "POST", &format!("/api/tasks/{}/done", id_of(args)?), None).await,
        "reopen_task" => send(inner, "POST", &format!("/api/tasks/{}/reopen", id_of(args)?), None).await,
        "thread_post" => send(inner, "POST", &format!("/api/tasks/{}/thread", id_of(args)?), Some(body_without_id(args))).await,
        "append_note" => append_note(inner, args).await,
        "service_pause" => send(inner, "POST", &format!("/api/services/{}/pause", id_of(args)?), None).await,
        "service_resume" => send(inner, "POST", &format!("/api/services/{}/resume", id_of(args)?), None).await,
        _ => Err(format!("Unknown tool: {}", name)),
    }
}

pub async fn call_tool(inner: &Router, state: &AppState, name: &str, args: Value) -> Value {
    match dispatch(inner, state, name, &args).await {
        Ok(v) => result(v.to_string(), false),
        Err(e) => result(e, true),
    }
}
