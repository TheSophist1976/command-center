# Task Deadline Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add an optional per-task `deadline` date (when the task is actually due) and relabel the existing task `due` date as "Target date" in user-facing text.

**Architecture:** `deadline` is a new `Option<NaiveDate>` on `Task`, stored in a new nullable `tasks.deadline` SQLite column and threaded through the same paths as `follow_up` (the most recent optional date field): `commands.rs` add/edit/show, `server.rs` REST, `mcp/tools.rs`, the web client. The `due` field, its flag, column, JSON key and file key keep their names; only display text changes.

**Tech Stack:** Rust (clap, rusqlite, axum, chrono), React + TypeScript + vitest (`web/`).

**Spec:** `docs/superpowers/specs/2026-12-21-task-deadline-design.md`

## Global Constraints

- Relabel only: do NOT rename `--due`, `due_date`, the `due` DB column, the `due` JSON/API key, or the `due:` key in the legacy `tasks.md` parser. Agents and services depend on them.
- `deadline` never affects `task next` ordering, recurrence, service scheduling, focus filters, notifications, or the review hand-off (`src/lifecycle.rs` is not edited except for struct literals).
- `deadline` format is `YYYY-MM-DD`; accepts ISO dates and weekday names via `parser::parse_due_date_input`; **past dates are allowed** (unlike `--due`, which uses `parse_new_due_date`).
- Empty string clears it on edit (CLI, API, MCP).
- Project `due` (labelled "Deadline" in `ProjectEditor.tsx`) and service "next run" wording are untouched.
- No `tasks.md` writer exists (`db.rs` only imports an old `tasks.md` once, at ~line 282; `follow_up`, `quadrant` and `delegate` are not in it either), so no format change, no `format_version` bump. `AGENTS.md` must still be updated (see CLAUDE.md).
- Work on a new branch `feat/task-deadline` created from the current branch.
- Verification commands: `cargo test --features tui` (Rust, as CI) and `cd web && npm test && npx tsc -b` (web).

## Review Focus

1. Existing databases without the column: opening one must migrate it and old rows read `deadline = None`.
2. A task with no deadline must serialize without a `deadline` key (existing JSON tests assert omitted keys), including in `TaskView` responses.
3. A past deadline is accepted and shown as overdue; a past `--due` is still rejected.
4. Editing only `--due` must not clear or change `deadline`, and vice versa; clearing with `""` works.
5. Deadline on a recurring task: completing it creates the next occurrence with `deadline = None` (the date belongs to one occurrence), mirroring `follow_up`.
6. Invalid input (`--deadline someday`) errors and leaves the task unchanged.

---

### Task 1: Model, storage and CLI

**Files:**
- Modify: `src/task.rs` (struct near `follow_up`, line ~480), `src/db.rs` (migration ~line 130, `insert_task_row`, `row_to_task`, the `SELECT` at ~line 308), `src/commands.rs` (`AddArgs`, `EditArgs`, add/edit bodies, show output ~line 424), `src/cli.rs` (`Add` and `Edit` variants), `src/bin/task.rs`, `src/bin/task_tui.rs`
- Modify (mechanical): every `Task { ... follow_up: None, ... }` literal in `src/*.rs` and `tests/*.rs` (about 60, mostly `src/server.rs` and `src/tui.rs` tests); add `deadline: None,` after each `follow_up: None,`.
- Test: `src/commands.rs`, `src/db.rs`, `src/lifecycle.rs` test modules

**Interfaces:**
- Produces: `Task.deadline: Option<NaiveDate>` with the same serde attributes as `follow_up` (omitted from JSON when `None`, serialized `YYYY-MM-DD`); `AddArgs.deadline: Option<String>`, `EditArgs.deadline: Option<String>`; `fn apply_deadline(t: &mut Task, deadline: Option<&str>, today: NaiveDate) -> Result<(), String>` in `src/commands.rs` (`None` leaves unchanged, `Some("")` clears, otherwise parses with `parser::parse_due_date_input`, error text `Invalid deadline: '<s>'. Use YYYY-MM-DD or a weekday`); CLI flag `--deadline` on `task add` and `task edit`; `task show` prints `deadline: YYYY-MM-DD` after the `due:` line when set.

- [ ] **Step 1: Create the branch.** `git switch -c feat/task-deadline`.

- [ ] **Step 2: Write failing tests** in `src/commands.rs` tests (use the `plain`/`add`/`edit` helpers the `follow_up_*` tests use):
  - `deadline_can_be_added_edited_and_cleared`: add with `deadline: Some("2099-03-01")` → `db::load(&path).unwrap().tasks[0].deadline == NaiveDate::from_ymd_opt(2099,3,1)`; edit with `Some("")` → `None`.
  - `deadline_accepts_past_dates_but_due_does_not`: edit `deadline: Some("2000-01-01")` is Ok and stored; edit `due: Some("2000-01-01")` is Err.
  - `deadline_and_due_are_independent`: set both, edit only `due`, deadline unchanged; edit only `deadline`, due unchanged.
  - `invalid_deadline_is_rejected_and_task_unchanged`: `Some("someday")` → Err, stored deadline still the old value.
  - `show_prints_deadline_line`: `show` output contains `deadline: 2099-03-01` and no `deadline:` line when unset.
  In `src/db.rs` tests: `deadline_column_is_added_to_an_old_database` — create a DB from the old schema helper used by the existing migration tests (the one near line 1548), open it through the normal open path, assert insert + load round-trips a deadline and old rows load as `None`.
  In `src/lifecycle.rs` tests: extend `recurring_completion_keeps_the_delegate_and_quadrant_but_not_the_follow_up` (or add a sibling) asserting the next occurrence has `deadline == None`.
  In `src/task.rs` tests: JSON omits `deadline` when `None` and contains `"deadline":"2025-12-31"` when set (next to the `due_date` serde tests at ~line 894).

- [ ] **Step 3: Run `cargo test --features tui`** — expected: compile failure (no `deadline` field).

- [ ] **Step 4: Implement.** Add the field and the literal fixes (`sed` over `follow_up: None,` is safe; check `git diff --stat` touches only test/struct-literal lines). In `db.rs`: `ALTER TABLE tasks ADD COLUMN deadline TEXT` with `.ok()` beside the `follow_up` migration; add `deadline` as the last column to the INSERT (placeholder `?22`), to `row_to_task` (index 21) and to the `SELECT` list, formatted/parsed like `follow_up`. Wire `apply_deadline` into both `add_as` and `edit_as` next to the `apply_assignment` calls (agents may set deadline; no actor restriction). Add `--deadline` clap args (help: `Deadline: when the task is actually due (YYYY-MM-DD or a weekday; "" clears; past dates allowed)` on edit, same without the `""` on add) and thread the field through the destructuring/constructors in `src/bin/task.rs` and `src/bin/task_tui.rs`. In `src/lifecycle.rs` the next-occurrence `Task` literal (~line 365) is built field by field with `follow_up: None` and a comment that the date belongs to one occurrence; add `deadline: None` there with the same reasoning. `db::write_all` (used by `db::save`) goes through `insert_task_row`, and `row_to_task` is only fed by the single `SELECT` at line ~308, so those are the only three SQL sites to change.

- [ ] **Step 5: Run `cargo test --features tui`** — expected: all pass.

- [ ] **Step 6: Commit** (`git add -A src tests` and commit `add optional task deadline to model, storage and CLI`).

---

### Task 2: REST API and MCP tools

**Files:**
- Modify: `src/server.rs` (`AddTaskRequest` ~line 255 and `EditTaskRequest` ~line 340 gain `deadline: Option<String>`; `add_task` calls `commands::apply_deadline(&mut new_task, req.deadline.as_deref(), today)` right after `apply_assignment`, and `edit_task` calls it on `t` inside the `let t` block right after `apply_assignment`, each with `.map_err(|e| app_error(StatusCode::BAD_REQUEST, e))?`), `src/mcp/tools.rs` (`task_fields`, line ~27: schema only)
- Test: `src/server.rs` tests (next to `edit_task_sets_quadrant_delegate_and_follow_up`), `tests/mcp_tools.rs`

**Interfaces:**
- Consumes: `commands::apply_deadline(t: &mut Task, deadline: Option<&str>, today: NaiveDate) -> Result<(), String>` (Task 1; make it `pub(crate)`). A validation `Err` becomes a 400, as `apply_assignment` errors already do in these handlers. MCP `add_task`/`edit_task` forward their arguments unchanged to these REST routes (`dispatch` in `src/mcp/tools.rs`), so the schema entry is the only MCP change; `TaskView` flattens `Task`, so `deadline` appears in responses with no extra code.
- Produces: `POST /api/tasks` and `PATCH /api/tasks/:id` accept `"deadline"`; task JSON includes `"deadline"` when set; MCP `add_task`/`edit_task` schema has `"deadline": "Deadline, YYYY-MM-DD (empty string clears on edit)"`.

- [ ] **Step 1: Write failing tests:** `edit_task_sets_and_clears_deadline` (PATCH `{"deadline":"2000-01-01"}` → 200 and `v["deadline"] == "2000-01-01"`; PATCH `{"deadline":""}` → `v.get("deadline").is_none()`); `add_task_accepts_deadline` (POST with deadline); `edit_task_rejects_invalid_deadline` (400); in `tests/mcp_tools.rs`, assert `add_task`'s input schema lists `deadline`.
- [ ] **Step 2: Run** `cargo test --features tui server:: mcp_tools` — expected FAIL.
- [ ] **Step 3: Implement** the request fields, handler calls and schema entry.
- [ ] **Step 4: Run** `cargo test --features tui` — expected pass.
- [ ] **Step 5: Commit** (`add deadline to REST API and MCP tools`).

---

### Task 3: Web client

**Files:**
- Modify: `web/src/types.ts` (`deadline?: string` on `Task`, after `follow_up`), `web/src/api.ts` (`addTask` input and `editTask` changes gain `deadline`), `web/src/components/DatePicker.tsx` (new optional prop `allowPast?: boolean`; when true `choose()` does not reject past dates and the "No due date" placeholder is replaced by the `display`), `web/src/components/TaskDetail.tsx` (new grid field), `web/src/components/TaskRow.tsx` (indicator), `web/src/dueWindow.ts` (new `isDeadlineOverdue`)
- Test: `web/src/dueWindow.test.ts` (create), `web/src/components/TaskDetail.test.tsx` (create if absent, else extend), `web/src/App.test.tsx` only if it already covers task editing

**Interfaces:**
- Produces: `isDeadlineOverdue(t: Task, today: Date): boolean` in `web/src/dueWindow.ts` — true when `t.status === 'open'`, `t.deadline` is set and earlier than `today`; `DatePicker` prop `allowPast?: boolean`.

- [ ] **Step 1: Write failing tests:**
  - `isDeadlineOverdue`: open task with yesterday's deadline → true; deadline today → false; done task → false; no deadline → false.
  - `TaskDetail` renders a "Deadline" field showing the task's deadline or "Not set", and choosing a date in the past calls `onEdit({ deadline: <date> })` (the target-date picker still ignores past dates).
  - `TaskRow` shows a deadline chip with title `Deadline YYYY-MM-DD` when set, styled with `var(--danger)` when overdue, and nothing when unset.
- [ ] **Step 2: Run** `cd web && npx vitest run` — expected FAIL.
- [ ] **Step 3: Implement.** In `TaskDetail.tsx` add `{ label: 'Deadline', node: <DatePicker id="field-deadline" allowPast value={task.deadline ?? ''} onSave={(v) => onEdit({ deadline: v })} display={...} /> }` right after the target-date field. In `TaskRow.tsx` add a small chip (calendar-clock icon from lucide-react plus the short date) after the title, using `isDeadlineOverdue` for the danger colour; do not alter the existing due column, `isOverdue`, `isIncomplete` or the sort functions.
- [ ] **Step 4: Run** `cd web && npm test && npx tsc -b` — expected pass.
- [ ] **Step 5: Commit** (`add deadline field to web task detail and rows`).

---

### Task 4: Relabel "due" as "Target date", TUI display, docs

**Files:**
- Modify (text only): `src/cli.rs` (help for task `--due`, `--due-before`), `src/tui.rs` (form label `"Due Date"` ~line 3121, status messages `"Due: "`/`"Due date cleared"` ~lines 1574–1589, detail line ~3186, column/view labels that refer to a *task's* due date), `web/src/components/TaskDetail.tsx` (`label: 'Due'` → `'Target date'`), `web/src/components/DatePicker.tsx` (`No due date` → `No target date`), `TaskRow.tsx`, `MobileTaskRow.tsx`, `NextQueue.tsx`, `MobileNewTaskSheet.tsx`, `web/src/filters.ts` (user-visible strings only), `AGENTS.md`
- Modify (deadline display): `src/tui.rs` task detail text (~line 3186) gains `Deadline: <date or ->`; `src/commands.rs` `task list` row is unchanged.
- Modify tests that assert the old strings (`src/tui.rs` tests ~4233–4287, `web/src/components/NextQueue.test.tsx`, any others `grep -rn "Due\b\|due date"` finds).

**Interfaces:**
- Consumes: `Task.deadline` (Task 1). Produces: nothing new in code; wording only.

- [ ] **Step 1: Update the affected existing tests first** to the new wording (`Target date`, `Target:` in TUI status messages, `Needs an agent · no target date`, etc.) and add a TUI test `detail_panel_shows_deadline` asserting the detail text includes `Deadline: 2099-03-01` for a task with one. Run `cargo test --features tui` and `cd web && npm test` — expected FAIL on exactly those assertions.
- [ ] **Step 2: Relabel.** Change only text a user reads that refers to a **task's** due date. Leave unchanged: identifiers, `ServicesView`/`ConvertToService` copy ("Next run", "due" meaning next run), `ProjectEditor` "Deadline", the `due_before` API parameter name, `View::NoDueDate` identifiers and the `no-due-date` config strings (stored in user config). Use `grep -rn -i "due" src web/src --include=*.rs --include=*.ts --include=*.tsx` to walk every hit and decide.
- [ ] **Step 3: Update `AGENTS.md`:** describe `--due` as the **target date** (when the human plans to do the work; rules otherwise unchanged), add `--deadline` to the `task add`/`task edit` examples with its rules (optional, past dates allowed, `""` clears, no effect on `task next` ordering), add a `deadline` line to the `task show` output description, and mention it in the Remote MCP field list. State that `deadline` is not a `tasks.md` key.
- [ ] **Step 4: Run** `cargo test --features tui` and `cd web && npm test && npx tsc -b` — expected all pass.
- [ ] **Step 5: Manual check** with a scratch DB (use the scratchpad directory, not the user's real task store): `task add "x" --deadline 2020-01-01`, `task show 1` prints `deadline: 2020-01-01`, `task edit 1 --deadline ""` removes it, `task add "y" --due 2020-01-01` still errors.
- [ ] **Step 6: Commit** (`relabel task due date as target date; show deadline in TUI; update AGENTS.md`).

---

## Self-review notes

- Spec coverage: field + storage + CLI (Task 1), API/MCP (Task 2), web form/inspector/list + overdue highlight (Task 3), relabel + TUI + AGENTS.md (Task 4).
- **Deviations from the spec, to confirm with Mark:** (a) no `tasks.md` metadata entry, because the file is read-only legacy and no serializer exists; (b) the TUI shows the deadline but cannot edit it, matching how `follow_up` is handled (set it from CLI or web); (c) recurring completion clears the deadline on the next occurrence.
