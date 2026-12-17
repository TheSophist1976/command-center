# Eisenhower quadrant and human delegation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add an Eisenhower `quadrant` field, a `delegate` + `follow_up` pair for handing tasks to people, and a managed people list with descriptions.

**Architecture:** Extend the existing task model through every layer: `src/task.rs` (types) → `src/db.rs` (SQLite columns + `people` table, same style as `projects`/`tags`) → `src/commands.rs` + `src/cli.rs` (rules and CLI) → `src/server.rs` (REST) → `web/src` (UI). Delegation rules live in one place (`commands.rs`) and are reused by the server.

**Tech Stack:** Rust (rusqlite, clap, axum, chrono), React + TypeScript (vitest) in `web/`.

**Spec:** `docs/superpowers/specs/2026-12-17-eisenhower-and-delegation-design.md`

## Global Constraints

- `quadrant` values, exactly: `urgent-important`, `important`, `urgent`, `neither`. Optional, unset by default. `priority` is untouched.
- `delegate` is a person's name, matched ignoring case (like agent names). `follow_up` is a date.
- `delegate` and `agent` are mutually exclusive; setting one clears the other. Clearing `delegate` clears `follow_up`.
- Only a human may set `delegate` (an actor with `TASK_AGENT` set is refused, as with `agent:human`).
- `delegate` must name an existing person. Services cannot be delegated.
- Removing a person with open delegated tasks is refused.
- Agents read people (name + description) but never write delegation.
- New columns are added by migration in `open_conn`; existing tasks unaffected.
- Update `AGENTS.md` for new fields/values/rules (required by `CLAUDE.md`).
- Run `cargo test` and `cd web && npm test` before each commit; both must pass.

## Review Focus

- Delegating to a name not in the people list (any case) is rejected; a differently-cased valid name is stored in the person's canonical case.
- Renaming a person updates `delegate` on their tasks; deleting one with open delegated tasks is refused, but done tasks don't block it.
- Setting `agent` on a delegated task (or `delegate` on an agent task) clears the other instead of leaving both.
- A `follow_up` with no delegate is rejected; clearing the delegate clears the follow-up; relative dates (`fri`) parse like `due`.
- A done or reopened delegated task: Delegated view lists only open ones; Next queue never shows delegated tasks.

---

### Task 1: Model, database and people registry

**Files:**
- Modify: `src/task.rs`, `src/db.rs`, and every `Task { .. }` literal that stops compiling (about 58; add the three new fields, `None`)
- Test: `src/db.rs` (`mod tests`), `src/task.rs`

**Interfaces:**
- Produces:
  - `pub enum Quadrant { UrgentImportant, Important, Urgent, Neither }` — derives like `Effort`, serde `kebab-case`, `Display`/`FromStr` using the four strings above (FromStr error lists valid values).
  - `Task` gains `quadrant: Option<Quadrant>`, `delegate: Option<String>`, `follow_up: Option<NaiveDate>` (serialized like `due_date`, skipped when `None`).
  - `pub struct Person { pub name: String, pub description: Option<String> }` (Serialize, Clone, PartialEq, Debug) in `src/db.rs`.
  - `db::list_people(path: &Path) -> Result<Vec<Person>, String>` (sorted by name, case-insensitive)
  - `db::get_person(path: &Path, name: &str) -> Result<Option<Person>, String>`
  - `db::create_person(path: &Path, name: &str, description: Option<&str>) -> Result<Person, String>` (blank name or duplicate → Err)
  - `db::update_person(path: &Path, name: &str, new_name: Option<&str>, description: Option<&str>) -> Result<Option<Person>, String>` (rename also rewrites `tasks.delegate`; `None` if not found; empty description clears)
  - `db::delete_person(path: &Path, name: &str) -> Result<bool, String>` (Err if any open task delegates to them)

- [ ] **Step 1: Write failing tests** in `src/db.rs`: `quadrant_delegate_follow_up_roundtrip` (save a task with all three fields, load, assert equal); `migration_adds_quadrant_delegate_follow_up_columns` (model on `test_migration_adds_work_status_column_to_pre_existing_db`); `people_crud_is_case_insensitive` (create "Dana", duplicate "dana" → Err, get "DANA" returns canonical "Dana"); `renaming_a_person_rewrites_delegate` ; `deleting_a_person_with_open_delegated_task_is_refused_but_done_task_is_not`. In `src/task.rs`: `quadrant_parses_and_displays_all_four_values`, `quadrant_rejects_unknown`.
- [ ] **Step 2: Run** `cargo test quadrant people` — expect compile/FAIL.
- [ ] **Step 3: Implement** the interfaces. Add columns `quadrant TEXT`, `delegate TEXT`, `follow_up TEXT` via the `ALTER TABLE tasks ADD COLUMN … .ok()` pattern; extend `insert_task_row`, `row_to_task` and the `SELECT` in `load_from_conn`; add `people (name TEXT PRIMARY KEY COLLATE NOCASE, description TEXT)` to `SCHEMA_SQL`. `create/update/delete_person` follow the transaction + `PRAGMA user_version` bump pattern of `create_project`/`delete_name`.
- [ ] **Step 4: Run** `cargo test` — all pass.
- [ ] **Step 5: Commit** `feat: quadrant, delegate and follow_up fields and a people registry`

### Task 2: Delegation rules, CLI and AGENTS.md

**Files:**
- Modify: `src/commands.rs`, `src/cli.rs`, `src/bin/task.rs`, `src/agent.rs`, `AGENTS.md`
- Test: `src/commands.rs` (`mod tests`), `src/agent.rs`

**Interfaces:**
- Consumes: Task 1 types and `db::*_person`.
- Produces:
  - `AddArgs` and `EditArgs` gain `quadrant: Option<String>`, `delegate: Option<String>`, `follow_up: Option<String>`. For `delegate` and `follow_up`, an empty string clears (same convention as `instructions`).
  - Rule enforcement inside `edit_as`/`add` (so the server can reuse them): human-only, person must exist (stored in canonical case), mutual exclusion with `agent`, `follow_up` requires a delegate, services refused, `follow_up` parsed with `parser::parse_due_date_input` (no past-date rejection).
  - `pub fn people_cmd(path: &Path, cmd: PeopleCmd, json: bool) -> Result<String, (i32, String)>` with `task people add <name> [--description]`, `list`, `edit <name> [--rename] [--description]`, `rm <name>`.
  - `task list --delegate <name>` filter; `task list` output shows `quadrant:`/`delegate:`/`follow_up:` like it shows `agent:`.
  - `agent::queue_json` output gains top-level `"people": [{name, description}]`.

- [ ] **Step 1: Write failing tests** in `commands.rs`: `delegate_requires_existing_person_and_uses_canonical_case`; `delegating_clears_agent_and_assigning_agent_clears_delegate`; `follow_up_without_delegate_is_rejected`; `clearing_delegate_clears_follow_up`; `follow_up_accepts_relative_dates`; `agent_actor_cannot_set_delegate`; `services_cannot_be_delegated`; `quadrant_set_and_cleared_via_edit`; `people_cmd_rm_refused_with_open_delegated_task`. In `agent.rs`: `queue_json_includes_people`; `delegated_task_is_never_eligible` (a task with `delegate` set and `agent` None is not returned by `eligible` for any agent — verify, no code change expected).
- [ ] **Step 2: Run** `cargo test delegate quadrant people follow_up` — expect FAIL.
- [ ] **Step 3: Implement** the rules in `edit_as`/`add`, the clap args in `cli.rs`, dispatch in `src/bin/task.rs`.
- [ ] **Step 4: Run** `cargo test` — pass.
- [ ] **Step 5: Update `AGENTS.md`:** document `quadrant` values, `delegate`/`follow_up` (agents never see delegated tasks in `task next`, never set them), the people list and `task people`. Mention `people` in the `task next --json` description.
- [ ] **Step 6: Commit** `feat: delegation rules, people CLI and docs`

### Task 3: Server API

**Files:**
- Modify: `src/server.rs`
- Test: `src/server.rs` (`mod tests`, follow the existing `send(...)` helper tests)

**Interfaces:**
- Consumes: Task 2 `AddArgs`/`EditArgs` rules.
- Produces:
  - `AddTaskRequest` and `EditTaskRequest` gain `quadrant`, `delegate`, `follow_up` (all `Option<String>`; `""` clears). Rule violations return 400 with the rule's message.
  - Routes: `GET/POST /api/people`, `PATCH/DELETE /api/people/:name`. JSON: `{name, description?}`; POST body `{name, description?}`; PATCH body `{name?, description?}`; DELETE with open delegated tasks → 409.
  - `TaskView` JSON includes the three new fields (via `Task` serialization).

- [ ] **Step 1: Write failing tests:** `people_api_crud` (create, duplicate → 400/409, patch rename, delete); `delete_person_with_open_delegation_is_409`; `edit_task_delegate_unknown_person_is_400`; `edit_task_sets_quadrant_delegate_and_follow_up` (assert response JSON fields); `edit_task_clearing_delegate_clears_follow_up`.
- [ ] **Step 2: Run** `cargo test people_api delegate` — expect FAIL.
- [ ] **Step 3: Implement** handlers, mapping `""` → clear as `edit_task` already does for `due`/`work_status`; register routes beside `/api/projects`. Broadcast change events the way project edits do.
- [ ] **Step 4: Run** `cargo test` — pass.
- [ ] **Step 5: Commit** `feat: quadrant, delegate and people in the server API`

### Task 4: Web UI

**Files:**
- Modify: `web/src/types.ts`, `web/src/api.ts`, `web/src/queue.ts`, `web/src/filters.ts`, `web/src/App.tsx`, `web/src/components/TaskDetail.tsx`, `web/src/components/Badges.tsx`, `web/src/components/SettingsDialog.tsx`, `web/src/test/fakeApi.ts`
- Create: `web/src/components/PeopleEditor.tsx`, `web/src/components/DelegatedView.tsx`, `web/src/delegated.ts`
- Test: `web/src/queue.test.ts`, `web/src/delegated.test.ts`, `web/src/components/DelegatedView.test.tsx`, `web/src/components/PeopleEditor.test.tsx`

**Interfaces:**
- Consumes: Task 3 routes.
- Produces:
  - `type Quadrant = 'urgent-important' | 'important' | 'urgent' | 'neither'`; `Task` gains `quadrant?`, `delegate?`, `follow_up?`; `interface Person { name: string; description?: string }`.
  - `api.ts`: `fetchPeople(): Promise<Person[]>`, `createPerson(p: Person)`, `updatePerson(name, {name?, description?})`, `deletePerson(name)`; `editTask`/`addTask` accept `quadrant`, `delegate`, `follow_up`.
  - `delegated.ts`: `groupByDelegate(tasks: Task[], today: string): { person: string; tasks: Task[] }[]` — open delegated tasks only, groups sorted by name, tasks by `follow_up` ascending (none last); `isFollowUpOverdue(t: Task, today: string): boolean`.
  - `QUADRANT_LABEL: Record<Quadrant, string>` in `Badges.tsx`, plus a `QuadrantBadge` component.

- [ ] **Step 1: Write failing tests:** `queue.test.ts`: `bandOf returns null for a delegated open task` (even with `work_status` triage conditions); `delegated.test.ts`: `groupByDelegate excludes done tasks and orders by follow_up with undated last`, `isFollowUpOverdue is true only before today`; `DelegatedView.test.tsx`: renders person groups and highlights overdue; `PeopleEditor.test.tsx`: add, edit description, delete shows the server's 409 message.
- [ ] **Step 2: Run** `cd web && npm test` — expect FAIL.
- [ ] **Step 3: Implement.** `bandOf` returns `null` when `t.delegate` is set. TaskDetail: a quadrant select (four labels + none), and an assignee control offering agents and people (choosing a person sets `delegate`, choosing an agent sets `agent`; the server clears the other), with a follow-up date input shown only when delegated (reuse `DatePicker`). Add a quadrant filter in `FilterPills`/`filters.ts` and a "Delegated" view reachable the same way Services is. `PeopleEditor` goes in `SettingsDialog` modelled on `ProjectEditor`. Update `fakeApi.ts` to serve `/api/people`.
- [ ] **Step 4: Run** `cd web && npm test && npm run build` — pass, no type errors.
- [ ] **Step 5: Commit** `feat: quadrant, delegation and people in the web UI`

### Task 5: Verify in the running app

**Files:** none (verification only; fix and re-commit if anything fails)

- [ ] **Step 1:** Run the `run` skill to launch the server against a scratch tasks db (not the user's real one). Via CLI create a person with a description, delegate a task with `--follow-up`, set a quadrant.
- [ ] **Step 2:** Confirm in the browser: the delegated task is absent from Next, present under Delegated for that person with the follow-up date; quadrant badge and filter work; the person's description appears in `task next --json` for an agent.
- [ ] **Step 3:** Run `cargo test && (cd web && npm test)` once more; report results.
