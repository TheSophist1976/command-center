# Tasks File — AI Instructions

**Before working with tasks, read this file in full.**

This document describes how to work with tasks via the `task` CLI (tasks are stored in a SQLite database, `tasks.db`), and how to find the tasks assigned to you.

This file is installed into your task directory by `task setup` and refreshed by `task update`; edit the copy in the source repo, not the installed one.

---

## Finding Your Agent Profile

Tasks can be assigned to specific AI agents using the `agent` field in the task metadata. Agent names are matched **ignoring case** (`--agent follow-up` finds tasks assigned to `Follow-up`).

**1. Say who you are.** Set `TASK_AGENT=<profile-name>` in the environment your harness starts you in. If you cannot, run from a directory inside your profile's directory (see below). Then check:

```bash
task whoami            # agent: <name>, source: TASK_AGENT or working-directory, dir: <profile dir>
task whoami --json
```

`TASK_AGENT` wins over the working directory. `task whoami` exits with an error if neither identifies an agent.

**2. Get your work queue:**

```bash
task next              # tasks you should work now, in order, one line each
task next --json       # the full queue: your instructions, your memory, and every task with its notes
```

`task next` uses `TASK_AGENT` (or the working directory) unless you pass `--agent <name>`, and `--limit N` caps the list. It applies the selection rules for you: only open tasks assigned to you; it **skips** tasks at `waiting-for-review` (already handed back), tasks at `needs-input` (blocked on the human), and recurring tasks that are not due yet; it orders by due date (earliest first, undated last) and then priority.

Each task in the JSON has a `pickup` value telling you why it is there:

| `pickup` | Meaning |
|----------|---------|
| `new` | Not started. |
| `continue` | Already `in-progress`; resume it. |
| `review_feedback` | The human left feedback; read `thread` first. |
| `service_run` | A due service. Do the run, then record it with `task service run` (see "Services" below). |
| `answered_question` | The human answered your `needs-input` question; the answer is the last section of `thread`. |
| `message` | The human wrote to you while you were working; read the end of `thread`. |

Alongside `task` it carries `thread` (the whole conversation with the human as one markdown body, or `null`), `unread` (true when the human wrote last and you have not replied) and `notes` (the other linked notes, each with `slug`, `title`, `body`). `review_thread` and `question` are deprecated aliases of `thread`. Top-level `instructions` and `memory` are your standing instructions and memory, so you do not need to read them separately.

**Without `TASK_AGENT`**, identity comes from the config file at `~/Library/Application Support/task-manager/config.md` (macOS) or `~/.config/task-manager/config.md` (Linux). Each `agent-*` entry defines a profile and its working directory:
```
agent-command-center: ~/code/command-center
agent-itential: ~/code/itential
```
The profile whose directory is the longest prefix of your current working directory is you. Example: with CWD `/Users/mark/code/command-center/src` your name is `command-center`.

**Tasks with `agent:human`** are for the human and should not be worked on by AI agents.

**Tasks with no `agent` field** are unassigned — do not work on these unless explicitly instructed.

**Delegated tasks** have a `delegate` (a person) instead of an `agent`: the human handed them to someone else. They never appear in `task next`, and you must not work them. Only the human delegates (`--delegate` is refused when `TASK_AGENT` is set).

---

## Reading Your Instructions

Each agent may have a set of operating instructions written by the human. **Read these at the start of every session before doing any work.**

Instructions are stored as a markdown note at:
```
<task-dir>/Notes/Agents/<your-agent-name>/instructions.md
```

Where `<task-dir>` is the directory containing `tasks.md` (resolved via `default-dir` in config or the file's parent directory).

**To read your instructions:**
```bash
task agent instructions <your-agent-name> show
```

Example (if your agent name is `command-center`):
```bash
task agent instructions command-center show
```

If no instructions file exists, the command prints "No instructions found." and you should proceed without them.

**The human can create or update your instructions with:**
```bash
task agent instructions <name> edit --title "My Agent Instructions" --body "Focus on..."
```

---

## Reading and Updating Memory

Each agent has a persistent memory file that accumulates learned patterns and preferences across sessions. **Read your memory at the start of every session after reading your instructions.**

Memory is stored at:
```
<task-dir>/Notes/Agents/<your-agent-name>/memory.md
```

**To read your memory:**
```bash
task agent memory <your-agent-name> show
```

If no memory file exists, the command prints "No memory found." and you should proceed without it — an empty memory is not an error.

**When to update memory** (after completing tasks):
- A preference or pattern has been observed at least twice
- A standing fact is established (recurring contact, project preference, known constraint)
- A past mistake is being corrected

**What NOT to store in memory:**
- One-off task details (those belong in the task note)
- Information specific to a single task that won't recur
- Anything likely to change within the current sprint

**To update your memory:**
```bash
task agent memory <name> edit --body "<updated content>"
```

**Suggested memory sections:** `## Preferences`, `## Patterns`, `## Standing Context`

---

## TUI Auto-Filter

When `task-tui` is launched from your project directory, it automatically applies a filter showing only tasks assigned to your agent. You will see `filter: agent:<name>` in the header. Press `Esc` to clear the filter and see all tasks.

---

## Working with Tasks

Tasks are stored in a SQLite database (`tasks.db` in your task directory), not a text file. Use the `task` CLI for every operation — do not attempt to open or edit `tasks.db` directly.

### Finding your tasks

```bash
task --file <task-dir>/tasks.db list --agent <your-agent-name> --status open
```

(Or, if you're running from inside your agent's working directory and it's already configured as `default-dir` for your profile, you can omit `--file`.)

### Reading a task's instructions

A task can carry its own **instructions**: what an agent or person should actually do for this task, kept separate from the `description` (which says what the task is about). **Before doing any work on a task, run `task show <id>` and read both the description and the `## Instructions` section** (it is printed only when the task has instructions). Task instructions are specific to that one task and supplement your agent instructions (see "Reading Your Instructions" above — that is a different thing: a standing note per agent, not a field on a task).

Do not rewrite a task's instructions yourself — the human owns them. If they are unclear or contradict your agent instructions, ask rather than guess (see the `needs-input` flow below).

### Adding a task

```bash
task add "Task title" --priority high --due 2026-03-15 --project Work --tags frontend,auth --agent command-center --description "Optional longer description" --instructions "Optional: what to do for this task"
```

Only `title` is required; `--priority` defaults to `medium`. `--due` takes `YYYY-MM-DD` or a weekday name (next future occurrence); a date before today is rejected with an error, here and in `task edit`. The id is assigned automatically — it will be printed in the output (`Created task 12: Task title`).

If the task's `--project` has a **default agent** and you do not pass `--agent`, the task is assigned to that agent. An explicit `--agent` always wins.

### Editing a task

```bash
task edit <id> --priority critical --due 2026-04-01
```

Only the fields you pass are changed. `updated` is set automatically.

`--instructions "<text>"` replaces the task's instructions; pass an empty string (`--instructions ""`) to clear them.

**Setting or changing recurrence:**

```bash
task edit <id> --recur weekly
```

Valid formats: `daily`, `weekly`, `monthly`, `yearly` (every occurrence); `daily:N`, `weekly:N`, `monthly:N`, `yearly:N` (every N); `weekly:DAY` (e.g. `weekly:fri`); `weekly:N:DAY` (every N weeks on DAY); `monthly:N:DAY` (the Nth DAY of the month, e.g. `monthly:2:mon` for the 2nd Monday). `DAY` is a 3-letter abbreviation (`mon`, `tue`, `wed`, `thu`, `fri`, `sat`, `sun`).

### Quadrant and delegation

- `quadrant` places a task on the Eisenhower matrix. Valid values: `urgent-important`, `important`, `urgent`, `neither`. It is set by the human and sits alongside `priority` (it does not replace it). `--quadrant ""` clears it.
- `delegate` is a person from the people list; `follow_up` is when the human wants to check back with them (`YYYY-MM-DD` or a weekday). `delegate` and `agent` are exclusive: setting one clears the other, and clearing `delegate` (`--delegate ""`) also clears `follow_up`. A `follow_up` needs a delegate, and services cannot be delegated.
- `task people list --json` shows each person's `name` and `description` (who they are and what can be delegated to them); `task next --json` includes the same list under `people`. **You may read it to suggest delegating a task** — post that suggestion on the task's thread; do not set `delegate` yourself.
- The human manages people with `task people add <name> --description "..."`, `task people edit <name> [--rename ...] [--description ...]` and `task people rm <name>` (refused while open tasks are delegated to them). `task list --delegate <name>` lists a person's tasks.

### Reporting your progress

Tasks have a `work_status` field, separate from open/done, so the human can track where you are on a task without you having to mark it done:

```bash
task edit <id> --work-status in-progress
```

Valid values: `todo`, `in-progress`, `waiting-for-review`, `changes-requested`, `needs-input`, and `failing` for services only (aliases `to-do`, `in_progress`/`inprogress`, `review`, `changes`, `needs_input`, and `fail`/`failed` are also accepted; `complete` and `done` are retired aliases for `waiting-for-review`).

Every state change goes through the lifecycle rules in `src/lifecycle.rs`, and an invalid move is refused with an error. With `TASK_AGENT` set you are the agent: you may set `in-progress`, `needs-input` and `waiting-for-review` (submit needs a linked note) on tasks assigned to an agent, never on a task assigned to `human` or to nobody, and you may not run `task done`, `task reopen`, reset to `todo`, convert services, pause or resume services, or reassign a task to `human`. `changes-requested` is set only by the human's feedback or answer, and `failing` only by `task service run <id> --result failed`. A human may pass `--force` to `task edit` or `task reopen` to skip transition rules; it never sets an agent-only state.

## Services

A service is a task with `kind: service`: a recurring agent job that needs no review. Every service must have a recurrence and a due date, and the due date always means "next run". A service can also be `paused`. Services are hidden from `task list`, the TUI and the web task views. They appear only in `task list --services`, `task service list` and the web Services screen. An existing task becomes a service with `task edit <id> --service` (give it `--recur` and `--due` if it lacks them), or with the Convert to service action in the web task inspector, which sends `kind: "service"` to `PATCH /api/tasks/:id` and resets the work status to `todo`.

```bash
task service add "<title>" --recur <pattern> [--due <date>] [--agent <name>] [--instructions "<text>"]
task service run <id> --result ok|failed [--summary "<text>"] [--json]
task service pause <id>
task service resume <id>
task service runs <id> [--limit N]
task service list
task service show <id>
task edit <id> --service | --no-service
```

`task service run` only works when the service is due (`due <= today`), not paused, and assigned to you. In one transaction it records a run (kept in its own `service_runs` table), moves the due date to the first scheduled date after today (missed dates are skipped, not caught up), and clears `work_status` on `ok` or sets it to `failing` on `failed`. `task done` is refused on a service, and `task rm` also deletes its runs. Resuming a service whose date has passed moves it to the first scheduled date on or after today.

**`changes-requested`** means the human left feedback and this task needs another round — read the whole conversation first (`task thread show <id>`, or `thread` in `task next --json`) for the complete history before doing anything, do the requested work, then reply with `task thread post <id> --reply "<summary>"` and set `--work-status waiting-for-review` again.

When the human edits a `waiting-for-review` task in the web UI without setting a work status themselves, two hand-offs happen automatically: assigning it to a (non-human) agent resets it to `todo`, so it shows up in that agent's `task next` again; deferring it (moving its due date later) reassigns it to `human` and clears the work status.

**The conversation.** Everything between you and the human on a task lives in one note, `task-<id>-thread`, as `## <Kind> — <YYYY-MM-DD>` sections: `Agent` (your replies), `Question` (yours), `Answer`, `Feedback`, `Message` and `Approval` (the human's), and `Snapshot`. You only ever write through the CLI, which links the note to the task and never rewrites history:

```bash
task thread show <id>                              # read the whole conversation
task thread post <id> --reply "<text>"             # reply; the work status does not change
task thread post <id> --question "<the question>"  # ask, and set needs-input in one step
```

Posting a reply or question also counts as the linked note that `waiting-for-review` requires. Do not edit the thread note by hand; the `task-<id>-question` and `task-<id>-review-thread` notes of older tasks are merged into it (the originals move to `Notes/.migrated/`), and `task thread migrate [--dry-run]` does that for every task at once. For callers that predate the thread, `task note show|append|edit` on those two old slugs still works, but appends to the thread instead of replacing it.

**`needs-input`** signals you've paused a task on a blocking question. Ask with `task thread post <id> --question "<the question>"`: it records the question and sets `needs-input`, which surfaces it as a badge in the command-center web UI even if the human isn't watching the terminal where you asked. A service cannot ask; record a failed run instead.

The human answers in the web UI. That appends an `## Answer — <YYYY-MM-DD>` section and sets `--work-status changes-requested`, so the task returns to your queue with `pickup: answered_question`. Read the end of the thread, treat it as the reply, set `--work-status in-progress`, and continue. If the human is watching your terminal and answers there instead, set `--work-status` back to `in-progress` yourself.

**Unsolicited messages.** While you are `todo`, `in-progress` or `changes-requested` the human may write to you without changing the status. Such a task comes back with `pickup: message` (or keeps its pickup, with `unread: true`). Read the end of the thread, acknowledge with `task thread post <id> --reply "..."`, and carry on; replying clears `unread`.

When the human approves your work from the web UI, an `Approval` section is added and the task is marked done.

**Update this as you work**, not just at the end — set `in-progress` when you start, `waiting-for-review` when you've finished and want the human to check your work before it's truly done.

**`work_status: waiting-for-review` does NOT mark the task done.** Only the human runs `task done <id>`; the CLI refuses it when `TASK_AGENT` is set.

### Completing a task

```bash
task done <id>
```

If the task has a recurrence set, completing it automatically creates the next occurrence as a new open task and reports its id. The new occurrence keeps the task's `instructions`.

### Reopening a task

```bash
task reopen <id>
```

### Deleting a task

```bash
task rm <id>
```

### Viewing full task detail

```bash
task show <id>
```

This prints the task's metadata, its description, and — if it has any — a `## Instructions` section.

### Projects

A project is a name that tasks reference through `--project`, plus metadata: `description`, `status`, `color`, `default_agent` and `due` (a `YYYY-MM-DD` deadline).

```bash
task project list [--all] [--json]
task project show <name> [--json]
task project add <name> --description "..." --status active --color blue --agent command-center --due 2026-12-31
task project edit <name> --status on-hold --rename "New name"
task project delete <name>
```

- `status` is `active`, `on-hold`, `done` or `archived`. `list` hides archived projects unless you pass `--all`.
- **Archiving or finishing a project only hides it.** Its tasks are untouched: they still appear in `task next`, `task list` and search, so keep working them.
- `--rename` updates every task that uses the project. `task project delete` clears the project from its tasks.
- In `edit`, an empty value (`--color ""`) clears a field.
- Humans own project metadata; do not change it unless a task tells you to.

### Rules to Never Break

- **Never guess or hand-construct a task id** — always use the id the CLI reports back to you (from `add`, `list`, or `show`).
- **Never edit `tasks.db` with a text editor or by hand** — it's a SQLite database, not a text file; use the CLI for every read and write.
- **Never treat a work status as equivalent to `task done`** — they're independent fields. Set `work_status` to keep the human informed; marking a task done is the human's move.

## Remote MCP (Claude Duet)

`task serve` can expose a remote, OAuth-protected MCP endpoint so Claude Duet (the human's phone/web Claude) can read and work tasks: list, show, next, threads, notes, projects, people, service runs, add, edit (including work status), complete, reopen, thread posts (answer, feedback, message, approve), note append, and service pause/resume. `add_task` and `edit_task` accept the task fields except `instructions` and `kind`: a token can assign tasks to agents (which then run on this machine with that agent's permissions) but cannot set instructions or create services. Duet acts as the human, not as an agent profile; it cannot delete tasks. This is set up and revoked by the human with `task mcp` (`set-passphrase`, `status`, `revoke`, `setup`). **Agents should keep using the `task` CLI as described above**; nothing in this document changes for them.
