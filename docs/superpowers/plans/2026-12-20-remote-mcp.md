# Remote MCP Server Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let Claude Duet (claude.ai / phone) read and work Command Center items through a remote, OAuth-protected MCP endpoint served by `task serve` and published with Tailscale Funnel.

**Architecture:** A second axum listener inside `task serve` (`127.0.0.1:4289`) serves only `/mcp` and the OAuth routes. MCP tool calls are executed by sending an in-process request to the existing web-UI API router (`server::router`), so lifecycle rules, validation and the write lock are reused rather than copied. Auth state (passphrase hash, registered clients, hashed tokens) lives in one `0600` JSON file in the config directory.

**Tech Stack:** Rust 2024, axum 0.7, tokio, serde_json, sha2 (already present); new: `argon2` (passphrase hash), `getrandom` (token bytes), `base64` (PKCE), `tower` (promoted from dev-dependency to dependency, for `oneshot`).

**Spec:** `docs/superpowers/specs/2026-12-20-remote-mcp-design.md`

## Spec deviations (found while reading the code; update the spec in Task 1)

- The web API acts as the **human**. Humans do not "ask questions" in a thread; they `answer`, give `feedback`, send a `message`, or `approve` (`server::ThreadPost { kind, text }`). So `thread_ask_question` is replaced by a single `thread_post(id, kind, text)`; `thread_reply` is dropped (it is `kind: "message"`).
- `service_run` records a run as the assigned agent and is refused for a human. Replaced by `service_runs(id)` (read), `service_pause(id)`, `service_resume(id)`.
- `next_tasks` takes an `agent` argument and reuses `commands::next` / `agent::queue_json`.

## Global Constraints

- Listener: `127.0.0.1`, port `4289`, override `TASK_MCP_PORT`. Off unless config key `mcp-public-url` **and** a passphrase are both set.
- Routes on that listener, and nothing else: `POST /mcp`, `GET /.well-known/oauth-protected-resource`, `GET /.well-known/oauth-authorization-server`, `POST /register`, `GET|POST /authorize`, `POST /token`. Every other path is 404, including `/api/*`.
- `Host` header must equal the host of `mcp-public-url` (port ignored); anything else is 403.
- OAuth 2.1 authorization code, PKCE `S256` only, dynamic client registration, rotating refresh tokens. Access token lifetime 1 hour.
- Passphrase stored as an argon2 hash; access/refresh tokens, auth codes stored only as SHA-256 hex. File mode `0600`.
- MCP: Streamable HTTP, JSON responses only (no SSE, no sessions). Methods: `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call`. Protocol version echoed from the client if it is `2025-03-26` or `2025-06-18`, otherwise `2025-06-18`.
- No delete, no project/people editing, never read the Todoist token. `AGENTS.md` and the README are updated in the same task as the behavior (per `CLAUDE.md`).
- Funnel: `tailscale funnel --bg --https=8443 http://127.0.0.1:4289`, public URL `https://omarchy.tail431c5d.ts.net:8443`. The existing tailnet-only `serve` on 443 is not touched. `task mcp setup` prints commands; it never runs `tailscale`.

## Review Focus

1. A revoked or expired access token must get `401` with a `WWW-Authenticate: Bearer resource_metadata=...` header, not a tool error (Duet re-auths on 401). Pinned in Task 6.
2. Replaying an auth code, or presenting a rotated-out refresh token, must fail and must not mint tokens. Pinned in Task 5.
3. `/api/tasks` (and every web-UI path) on the MCP port returns 404, with and without a valid token. Pinned in Task 6.
4. A tool call that the lifecycle refuses (e.g. `complete_task` on a task in a state that forbids it) returns an MCP result with `isError: true` and the refusal text, not a JSON-RPC protocol error. Pinned in Task 3.
5. Wrong passphrase repeatedly: after 5 failures in 15 minutes `/authorize` returns 429 even for the right passphrase. Pinned in Task 5.

---

### Task 1: Verify connector requirements, fix the spec

**Files:**
- Modify: `docs/superpowers/specs/2026-12-20-remote-mcp-design.md`

**Interfaces:**
- Produces: confirmed values later tasks use: the allowed OAuth redirect URIs/hosts for Claude connectors, whether dynamic client registration is required, and the supported MCP protocol versions.

- [ ] **Step 1:** Read the current Claude custom-connector documentation (remote MCP, authentication). Record in the spec's "Open items" section: required OAuth features, Claude's callback URL(s), supported transports.
- [ ] **Step 2:** Edit the spec to apply the "Spec deviations" listed above and the confirmed values. If connectors turn out not to support dynamic client registration or need a different flow, stop and report to Mark before continuing.
- [ ] **Step 3: Commit**

```bash
git add docs/superpowers/specs/2026-12-20-remote-mcp-design.md docs/superpowers/plans/2026-12-20-remote-mcp.md
git commit -m "docs: remote MCP design and plan"
```

---

### Task 2: Auth store and `task mcp` commands

**Files:**
- Create: `src/mcp/mod.rs` (just `pub mod store;` for now), `src/mcp/store.rs`
- Modify: `src/lib.rs` (`pub mod mcp;`), `Cargo.toml` (argon2, getrandom, base64), `src/cli.rs` (`Command::Mcp { command: McpCommand }`, `McpCommand::{SetPassphrase { passphrase: Option<String> }, Status, Revoke, Setup}`), `src/bin/task.rs` (dispatch)
- Test: unit tests in `src/mcp/store.rs`

**Interfaces:**
- Produces (all in `crate::mcp::store`):
  - `pub struct Store { path: PathBuf }`; `Store::open(path: &Path) -> Store`; `Store::default_path() -> PathBuf` (`<config dir>/task-manager/mcp-auth.json`, honoring `TASK_CONFIG_FILE`'s directory like `config::config_path`)
  - `set_passphrase(&self, pw: &str) -> Result<(), String>` (rejects < 12 chars); `check_passphrase(&self, pw: &str) -> bool`; `has_passphrase(&self) -> bool`
  - `register_client(&self, redirect_uris: Vec<String>, name: Option<String>) -> Result<Client, String>` with `Client { client_id: String, redirect_uris: Vec<String>, name: Option<String> }`; `get_client(&self, id: &str) -> Option<Client>`
  - `issue_code(&self, client_id: &str, redirect_uri: &str, code_challenge: &str) -> Result<String, String>` (single use, 5 min); `redeem_code(&self, code: &str, client_id: &str, redirect_uri: &str, code_verifier: &str) -> Result<TokenPair, String>`
  - `refresh(&self, refresh_token: &str, client_id: &str) -> Result<TokenPair, String>` (rotates; reuse of an old refresh token revokes that client's whole token family)
  - `verify_access(&self, token: &str) -> bool`
  - `revoke_all(&self) -> Result<usize, String>` (tokens, codes and clients; passphrase kept; returns tokens removed)
  - `TokenPair { access_token: String, refresh_token: String, expires_in: u64 }`
  - `record_failure(&self, now: i64)` / `locked_out(&self, now: i64) -> bool` (5 failures within 900 s)

- [ ] **Step 1: Write failing tests** in `store.rs`: `passphrase_roundtrip_and_min_length`; `file_is_0600_and_contains_no_plaintext` (assert neither the passphrase nor an issued token string appears in the file); `code_is_single_use`; `pkce_verifier_must_match_challenge` (challenge = base64url-no-pad of SHA-256 of verifier; wrong verifier fails); `code_bound_to_client_and_redirect_uri`; `refresh_rotates_and_old_refresh_reuse_revokes_family`; `revoke_all_invalidates_access_tokens`; `lockout_after_five_failures_in_window`.
- [ ] **Step 2:** Run `cargo test --lib mcp::store` → FAIL (module missing).
- [ ] **Step 3:** Implement the interfaces above in `store.rs`. One JSON file, written atomically (temp file + rename) then `chmod 0600`; random values are 32 bytes from `getrandom`, base64url-encoded; hashes are SHA-256 hex.
- [ ] **Step 4:** Implement `task mcp set-passphrase` (prompt twice without echo when no value is given on the command line, like `auth::prompt_for_token`), `status` (prints: passphrase set?, `mcp-public-url`, number of clients and live tokens, whether the listener would start), `revoke`, and `setup` (prints the two `tailscale` commands and the connector URL `<mcp-public-url>/mcp`; prints a reminder that Funnel must be enabled for the node in the tailnet policy). `mcp-public-url` is set with the existing `task config set mcp-public-url <url>`; reject non-`https` values at use time, not at config time.
- [ ] **Step 5:** Run `cargo test --lib mcp::store` → PASS; run `cargo build` and `target/debug/task mcp status` on a temp `TASK_CONFIG_FILE` → prints "passphrase: not set".
- [ ] **Step 6: Commit** `git add -A src Cargo.toml Cargo.lock && git commit -m "mcp: auth store and task mcp commands"`

---

### Task 3: MCP core, read tools, work tools

**Files:**
- Create: `src/mcp/rpc.rs` (JSON-RPC + MCP methods), `src/mcp/tools.rs` (tool table + dispatch)
- Modify: `src/mcp/mod.rs`, `Cargo.toml` (`tower` as a normal dependency)
- Test: `tests/mcp_tools.rs`

**Interfaces:**
- Consumes: `server::router(state: AppState) -> Router` (existing; includes the web API and Host check; requests must carry `Host: 127.0.0.1`), `commands::next` / `agent::queue_json` for `next_tasks`.
- Produces:
  - `pub async fn handle_rpc(inner: &Router, state: &AppState, body: serde_json::Value) -> Option<serde_json::Value>` (`None` for notifications). Unknown method → JSON-RPC error `-32601`; malformed → `-32600`.
  - `pub fn tool_list() -> Vec<serde_json::Value>`: each has `name`, `description`, `inputSchema`, `annotations { readOnlyHint, destructiveHint: false }`.
  - `pub async fn call_tool(inner: &Router, state: &AppState, name: &str, args: serde_json::Value) -> serde_json::Value`, returning `{ "content": [{ "type": "text", "text": <json string> }], "isError": bool }`. Non-2xx from the inner router → `isError: true` with the inner `error` text.

  Tool → inner request (all via `tower::ServiceExt::oneshot`, JSON bodies):
  - `list_tasks{status?,agent?,project?,tag?,due_before?}` → `GET /api/tasks?...`; `get_task{id}` → `GET /api/tasks/:id`; `thread_show{id}` → `GET /api/tasks/:id/thread`; `list_notes{id}` → `GET /api/tasks/:id/notes`; `list_projects{include_archived?}` → `GET /api/projects`; `list_people{}` → `GET /api/people`; `service_runs{id}` → `GET /api/services/:id/runs`
  - `next_tasks{agent, limit?}` → `agent::queue_json` directly (same output as `task next --json`)
  - `add_task` → `POST /api/tasks` (`AddTaskRequest` fields); `edit_task{id, ...EditTaskRequest fields}` → `PATCH /api/tasks/:id` (`work_status` goes through this, so there is no separate `set_work_status` tool; the `edit_task` description says so)
  - `complete_task{id}` → `POST /api/tasks/:id/done`; `reopen_task{id}` → `POST /api/tasks/:id/reopen`
  - `thread_post{id, kind: answer|feedback|message|approve, text?}` → `POST /api/tasks/:id/thread`
  - `append_note{id, slug, text}`: read the note through the notes API, then `PUT /api/notes/:slug` with the body plus `text` appended (blank line separated); error if `slug` is not linked to task `id`
  - `service_pause{id}` / `service_resume{id}` → `POST /api/services/:id/pause|resume`

- [ ] **Step 1: Write failing tests** in `tests/mcp_tools.rs` using a temp database and `handle_rpc` directly: `tools_list_has_exactly_the_agreed_tools` (assert the full name set, so `delete_task` can never appear silently); `initialize_echoes_supported_protocol_version`; `notification_gets_no_response`; `unknown_method_is_jsonrpc_error`; `add_task_then_list_and_get`; `edit_task_sets_work_status`; `complete_task_marks_done_and_reports_next_occurrence_for_recurring`; `refused_lifecycle_move_is_tool_error_not_protocol_error` (e.g. `reopen_task` on an open task → `isError: true`); `thread_post_message_appears_in_thread_show`; `append_note_requires_linked_slug`; `next_tasks_matches_cli_json_shape`.
- [ ] **Step 2:** `cargo test --test mcp_tools` → FAIL.
- [ ] **Step 3:** Implement `rpc.rs` and `tools.rs` per the interfaces. Build the request with `axum::http::Request`, set `Host: 127.0.0.1` and `content-type: application/json`, and read the body with `axum::body::to_bytes`.
- [ ] **Step 4:** `cargo test --test mcp_tools` → PASS.
- [ ] **Step 5: Commit** `git commit -am "mcp: JSON-RPC core and task tools"` (add new files first).

---

### Task 4: OAuth discovery and client registration

**Files:**
- Create: `src/mcp/oauth.rs`
- Modify: `src/mcp/mod.rs`
- Test: `tests/mcp_oauth.rs`

**Interfaces:**
- Consumes: `store::Store`, the public base URL string.
- Produces: `pub fn oauth_routes() -> Router<Arc<McpState>>` where `pub struct McpState { pub store: Store, pub public_url: String, pub inner: Router, pub app: AppState }` (defined in `mod.rs`), with these handlers:
  - `GET /.well-known/oauth-protected-resource` → `{ resource: <public_url>/mcp, authorization_servers: [<public_url>], bearer_methods_supported: ["header"] }`
  - `GET /.well-known/oauth-authorization-server` → issuer, `authorization_endpoint`, `token_endpoint`, `registration_endpoint`, `response_types_supported: ["code"]`, `grant_types_supported: ["authorization_code","refresh_token"]`, `code_challenge_methods_supported: ["S256"]`, `token_endpoint_auth_methods_supported: ["none"]`
  - `POST /register` (RFC 7591): body `{ redirect_uris, client_name? }` → `201 { client_id, redirect_uris, ... }`. Redirect URIs must be `https` and on the hosts confirmed in Task 1, or `http://localhost`/`127.0.0.1` for local testing only when `TASK_MCP_ALLOW_LOCAL_REDIRECT=1`; otherwise `400 invalid_redirect_uri`.

- [ ] **Step 1: Write failing tests:** `metadata_documents_use_public_url`; `register_returns_client_id_and_persists`; `register_rejects_non_https_redirect`; `register_rejects_unknown_redirect_host`.
- [ ] **Step 2:** Run `cargo test --test mcp_oauth` → FAIL.
- [ ] **Step 3:** Implement the three handlers.
- [ ] **Step 4:** Run → PASS.
- [ ] **Step 5: Commit** `git commit -am "mcp: oauth metadata and client registration"` (add new files first).

---

### Task 5: `/authorize` and `/token`

**Files:**
- Modify: `src/mcp/oauth.rs`
- Test: `tests/mcp_oauth.rs`

**Interfaces:**
- Consumes: `Store::{get_client, check_passphrase, record_failure, locked_out, issue_code, redeem_code, refresh}`.
- Produces: `GET /authorize?response_type=code&client_id&redirect_uri&code_challenge&code_challenge_method=S256&state` → HTML consent page with a passphrase field (form posts back to `/authorize`, carrying the same parameters as hidden fields; page states which client name is asking and which tasks access it grants). `POST /authorize` → correct passphrase: `302` to `redirect_uri?code=...&state=...`; wrong passphrase: `401` page re-rendered and `record_failure`; locked out: `429`. Unknown client, mismatched `redirect_uri`, missing/non-`S256` challenge: `400` page (never redirect on these). `POST /token` (form-encoded): `grant_type=authorization_code` (`code`, `client_id`, `redirect_uri`, `code_verifier`) or `refresh_token` (`refresh_token`, `client_id`) → `{ access_token, token_type: "Bearer", expires_in, refresh_token }`; failures → `400 { error: "invalid_grant" }` with `Cache-Control: no-store`.

- [ ] **Step 1: Write failing tests:** full happy path (register → authorize POST with the right passphrase → token → refresh); `wrong_passphrase_is_401_and_no_code_issued`; `lockout_returns_429_even_with_correct_passphrase` (5 wrong attempts first); `auth_code_replay_fails`; `rotated_refresh_token_replay_fails_and_revokes_family`; `wrong_code_verifier_fails`; `redirect_uri_mismatch_is_400_not_redirect`; `plain_challenge_method_rejected`; `authorize_page_html_escapes_parameters` (a `state` containing `"><script>` is escaped in the page).
- [ ] **Step 2:** Run `cargo test --test mcp_oauth` → FAIL on the new tests.
- [ ] **Step 3:** Implement the handlers; HTML is a small inline template string, escaping every interpolated value.
- [ ] **Step 4:** Run → PASS.
- [ ] **Step 5: Commit** `git commit -am "mcp: authorize and token endpoints"`

---

### Task 6: MCP listener, bearer check, isolation, startup gating

**Files:**
- Modify: `src/mcp/mod.rs`, `src/server.rs` (`serve` spawns the MCP listener; share the same `AppState`/`write_lock`)
- Test: `tests/mcp_oauth.rs`, `tests/mcp_tools.rs`

**Interfaces:**
- Produces: `pub fn router(state: Arc<McpState>) -> Router` combining `oauth_routes()` and `POST /mcp`, wrapped in a Host check (host of `public_url` only) and a bearer check on `/mcp` only. `pub async fn serve_if_configured(app: AppState, store_path: PathBuf) -> Result<Option<tokio::task::JoinHandle<()>>, String>`: returns `Ok(None)` and prints one line saying why when `mcp-public-url` is unset, not `https`, or no passphrase exists. `server::serve` calls it after building `AppState` and keeps the handle alive for the process lifetime.
- Bearer failure: `401` with `WWW-Authenticate: Bearer resource_metadata="<public_url>/.well-known/oauth-protected-resource"`.

- [ ] **Step 1: Write failing tests:** `mcp_without_token_is_401_with_resource_metadata_header`; `revoked_token_is_401` (issue, `revoke_all`, call); `expired_token_is_401` (store test hook to age a token); `valid_token_can_call_tools_list`; `api_paths_are_404_on_mcp_port` (`/api/tasks`, `/api/version`, `/`, `/index.html`, with and without a valid token); `wrong_host_header_is_403`; `listener_not_started_without_public_url_or_passphrase` (call `serve_if_configured`, expect `Ok(None)`); `http_public_url_is_refused`.
- [ ] **Step 2:** Run → FAIL.
- [ ] **Step 3:** Implement. Bind `127.0.0.1:<TASK_MCP_PORT or 4289>`; a bind failure is logged and does not stop the web UI.
- [ ] **Step 4:** Run `cargo test` (whole suite) → PASS.
- [ ] **Step 5: Commit** `git commit -am "mcp: listener, bearer auth, isolation"`

---

### Task 7: Docs and end-to-end check

**Files:**
- Modify: `AGENTS.md` (new section "Remote MCP (Claude Duet)": commands, config key, tool list, that agents should keep using the CLI), `README.md` (setup steps: set passphrase, set `mcp-public-url`, Funnel commands, adding the connector in Claude, revoking), `docs/superpowers/specs/2026-12-20-remote-mcp-design.md` (status: implemented)
- Test: `e2e/` is Playwright for the web UI and is not extended; instead a script `tests/mcp_smoke.sh`

**Interfaces:**
- Consumes: the built `task` binary.

- [ ] **Step 1:** Write `tests/mcp_smoke.sh`: start `task serve` on temp db/config with `TASK_SERVER_PORT=0`-style free ports, `TASK_MCP_PORT`, `TASK_MCP_ALLOW_LOCAL_REDIRECT=1`; set passphrase and `mcp-public-url http://...` is refused, so the script uses an `https` URL whose host is `localhost` and sends `Host: localhost` with curl. It registers a client, runs authorize/token with curl, calls `tools/list` and `add_task`, then `task list --json` must show the new task. Exits non-zero on any mismatch.
- [ ] **Step 2:** Run it → PASS.
- [ ] **Step 3:** Update the docs listed above.
- [ ] **Step 4:** Manual verification with Mark (not automated): enable Funnel for the node, run the two printed `tailscale` commands, add `https://omarchy.tail431c5d.ts.net:8443/mcp` as a custom connector in Claude, complete the passphrase consent, and ask Duet to list tasks and add one. Complete the consent from Chrome and from Safari/phone (the post-approval redirect under the CSP `form-action` is unverified in real browsers). If every request returns 403, Funnel probably does not forward the public `Host` header (unverified).
- [ ] **Step 5: Commit** `git commit -am "mcp: docs and smoke test"`
