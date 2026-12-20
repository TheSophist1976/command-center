# task

A fast CLI task manager for developers and AI agents. Tasks are stored in a local SQLite database (`tasks.db`). Notes remain plain Markdown files alongside it.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/TheSophist1976/command-center-releases/main/install.sh | sh
task setup     # choose your task/notes directories; installs AGENTS.md and Claude skills
task serve     # web UI at http://127.0.0.1:4287
```

The one-liner downloads prebuilt binaries from the `TheSophist1976/command-center-releases` repo, verifies their SHA-256 checksum, and installs `task` into `~/.local/bin` (set `INSTALL_DIR` to change that). It installs the latest **stable** release; pre-releases (tags like `v4.1.0-rc.1`) are skipped, and you can install one explicitly with `RELEASE_TAG=v4.1.0-rc.1`. Supported platforms: macOS (Apple Silicon and Intel) and Linux (x86_64 and arm64). To build from source instead, see "Develop from source" below.

`task serve` serves the web UI embedded in the binary (no separate frontend build needed). Set `TASK_SERVER_PORT` to override the default port.

## Update

```sh
task update            # or: task update --check
```

`task update --check` only reports whether a newer release exists; it does not install anything.

The web UI also shows the running version and an **Update** button when a newer release exists. It restarts the server automatically (about a second of downtime).

## Develop from source

### Build

Requires [Rust](https://rustup.rs/) (1.75+).

```sh
cd web && npm ci && npm run build && cd ..   # the web UI is embedded in the binary
cargo build --release
```

This produces `target/release/task` (CLI, notes and `task serve`). The terminal UI (`task-tui`) is deprecated: its source and the `tui` cargo feature remain, but it no longer compiles and is not built or released.

## Releasing

Releases are cut by GitHub Actions (`.github/workflows/release.yml`); there is no local deploy step. (`deploy.sh` is deprecated and only prints a pointer here.)

1. Merge your change to `main` through a PR. The `ci` workflow must pass on it.
2. Merge a `chore: release X.Y.Z` commit that bumps `version` in `Cargo.toml`. When `ci` passes on that commit on `main`, `tag-release.yml` pushes the `vX.Y.Z` tag, which starts the release. If `ci` fails, nothing is tagged.

   You can also push a tag by hand (`git tag v4.5.0 && git push origin v4.5.0`); the release still runs the full gate first. A tag containing `-` (e.g. `v4.5.0-rc.1`) is published as a pre-release, which `install.sh` and `task update` skip.

### The gate (`.github/workflows/ci.yml`)

Runs on every pull request, every push to `main`, daily on `main`, and again inside every release:

| Job | What it does |
|-----|--------------|
| `test` | Builds the web UI; runs `cargo test --features tui` (unit tests, including the full lifecycle transition matrix in `src/lifecycle.rs`, and the CLI/HTTP integration tests in `tests/`); shellchecks and tests `install.sh` |
| `e2e` | Builds `task` and runs the Playwright suite in `e2e/` against `task serve`, with the CLI playing the agent |
| `security` | `cargo audit --deny unsound`, `npm audit` (any severity) for `web/` and `e2e/`, and no open Dependabot, code scanning or secret scanning alerts on the repo |
| `ci passed` | Succeeds only if all three did; make it the required status check for `main` |

The repo-alerts check needs a `SECURITY_ALERTS_TOKEN` secret: a fine-grained token on this repo with read access to Dependabot alerts, code scanning alerts and secret scanning alerts. Without it the step only warns; the lockfile audits still run.

Run the gate locally:

```sh
(cd web && npm ci && npm run build) && cargo test --features tui
cargo build && (cd e2e && npm ci && npx playwright install chromium && npx playwright test)
cargo audit --deny unsound && (cd web && npm audit) && (cd e2e && npm audit)
```

### The release workflow

It runs these jobs in order, and any failure stops the release:

| Job | What it does |
|-----|--------------|
| `ci` | The full gate above, on the tagged commit |
| `verify` | Fails unless the tag equals the `Cargo.toml` version |
| `build` | Builds the web UI and `task` (release) for macOS arm64/x64 and Linux x64/arm64, and packages each as a `.tar.gz` |
| `checksums` | Generates `SHA256SUMS` for the archives |
| `smoke` | Installs the just-built artifact with `install.sh` on clean macOS and Linux runners and checks `task --version` |
| `publish` | Copies `install.sh` to the `command-center-releases` repo and creates the GitHub release there with generated notes |

Publishing needs the `RELEASES_REPO_TOKEN` repository secret. Once the release exists, users get it with `task update` or the web UI's **Update** button.

## Quick Start

```sh
# Launch the interactive TUI
task-tui

# Use a specific task file
task-tui --file ~/projects/tasks.md
```

## CLI Commands

### Auth

| Command | Description |
| --- | --- |
| `task auth todoist [--token TOKEN]` | Store Todoist API token |
| `task auth status` | Show authentication status |
| `task auth revoke` | Revoke stored tokens |

### Config

| Command | Description |
| --- | --- |
| `task config set <key> <value>` | Set a configuration value |
| `task config get <key>` | Get a configuration value |

### Tasks

| Command | Description |
| --- | --- |
| `task add "<title>" [--priority p] [--due date] [--project p] [--tags a,b] [--agent name] [--description "text"]` | Add a task (only title required; priority defaults to `medium`) |
| `task list [--status open\|done] [--agent name] [--project name] [--tag t] [--due-before YYYY-MM-DD]` | List tasks, filtered |
| `task show <id>` | Show full detail for one task |
| `task edit <id> [--title] [--priority] [--due] [--project] [--tags] [--agent] [--description] [--effort]` | Edit a task — only the fields you pass are changed |
| `task done <id>` | Mark done (spawns the next occurrence if the task recurs) |
| `task reopen <id>` | Reopen a completed task |
| `task rm <id>` | Delete a task |

### Notes

Notes are stored in a `Notes/` subdirectory alongside `tasks.db`.

| Command | Description |
| --- | --- |
| `task note list` | List all notes |
| `task note add "<title>"` | Create a note |
| `task note add "<title>" --task <id>` | Create a note and link to a task |
| `task note show <slug>` | Show a note's content |
| `task note edit <slug> --title "<title>"` | Edit a note's title |
| `task note edit <slug> --body "<body>"` | Edit a note's body |
| `task note rm <slug>` | Delete a note |
| `task note link <slug> <task-id>` | Link an existing note to a task |
| `task note unlink <task-id>` | Unlink the note from a task |

### Global Flags

| Flag | Description |
| --- | --- |
| `--file <path>` | Use a custom task database (default: `tasks.db` in current directory) |

## Interactive TUI

Launch with `task-tui`.

### Views

Cycle with `v` (forward) / `V` (backward):

| View | Description |
| --- | --- |
| **Due** | Tasks due in the current window (see below) — default view |
| **No Due Date** | Open tasks with no due date |
| **Recurring** | Tasks with a recurrence pattern |
| **Notes** | Markdown notes manager |

The **Due** view has a sub-window that controls which tasks are shown. Toggle with `]` (wider) and `[` (narrower):

| Window | Tasks shown |
| --- | --- |
| Day | Due today, overdue, incomplete (missing date or agent) |
| Week | Due this calendar week + overdue |
| Month | Due this month + overdue |
| Year | Due this year + overdue |
| All | All open tasks |

### Keybindings

**Navigation**

| Key | Action |
| --- | --- |
| `j` / `↓` | Move down |
| `k` / `↑` | Move up |
| `v` | Next view |
| `V` | Previous view |
| `]` | Expand Due window (Day→Week→Month→Year→All) |
| `[` | Shrink Due window |
| `Tab` | Toggle detail panel |
| `Esc` | Clear active filter / cancel |
| `q` | Quit |

**Task Operations**

| Key | Action |
| --- | --- |
| `Enter` / `Space` | Toggle task status (open ↔ done) |
| `a` | Add new task |
| `e` | Edit title |
| `p` | Edit priority (`c`=critical, `h`=high, `m`=medium, `l`=low) |
| `t` | Edit tags |
| `r` | Edit description |
| `R` | Edit recurrence pattern |
| `A` | Set agent |
| `f` / `/` | Filter tasks |
| `^r` | Reload tasks from disk |

**Due Date**

| Key | Action |
| --- | --- |
| `d` | Edit due date (type `YYYY-MM-DD`, empty to clear) |
| `T` | Set due today |
| `N` | Set due tomorrow |
| `W` | Set due next week (7 days) |
| `M` | Set due next month |
| `Q` | Set due 3 months out |
| `Y` | Set due 1 year out |
| `X` | Clear due date |

**Grouping**

| Key | Action |
| --- | --- |
| `G` | Cycle grouping: none → project → agent → priority → none |
| `:group <field>` | Set grouping explicitly (`agent`, `project`, `priority`, `none`) |

**Notes**

| Key | Action |
| --- | --- |
| `n` | Open note picker (link or create note for selected task) |
| `g` | Open linked note in editor |

In the **Notes view**: `a` to create, `Enter` to edit, `d` to delete (with confirmation).

In the **note editor**: `Ctrl+S` to save, `Esc` to exit (prompts if unsaved).

**Integrations**

| Key | Action |
| --- | --- |
| `C` | Open Claude session browser for selected task |
| `i` | Import tasks from Todoist (background) |
| `S` | Sync Slack inbox (background) |
| `D` | Set default task directory |

### Filtering

Press `f` or `/` to enter filter mode:

| Expression | Description |
| --- | --- |
| `status:open` / `status:done` | Filter by status |
| `priority:high` | Filter by priority (`critical`, `high`, `medium`, `low`) |
| `tag:<name>` | Filter by tag |
| `project:<name>` | Filter by project |
| `title:<text>` | Case-insensitive title match |

Multiple filters can be combined with spaces. Press `Esc` in normal mode to clear.

### Status Indicators

| Indicator | Meaning |
| --- | --- |
| `[ ]` | Open task |
| `[x]` | Done task (greyed out) |
| `[!]` | Overdue (red) |
| `[?]` | Incomplete — missing due date or agent (amber) |

### Detail Panel

Press `Tab` to toggle a right-side panel showing all task fields. Navigate fields with `j`/`k`, press `Enter` to edit inline, `s` to save, `d` to discard.

### Grouping

Press `G` to cycle through groupings, or use `:group <field>` in command mode. Group headings show the field name and value. Navigation respects group order. The active grouping is saved to config and restored on launch.

## Task Operations

### Deleting a Task

Task deletion is done via the CLI. There is no delete key in the TUI.

```sh
task rm <id>
```

### Priority Levels

`critical` > `high` > `medium` > `low`. Set in TUI with `p` then `c`/`h`/`m`/`l`.

### Recurrence Patterns

Set with the `R` key in the TUI.

| Pattern | Description |
| --- | --- |
| `daily` | Every day |
| `weekly` | Every week |
| `monthly` | Every month |
| `yearly` | Every year |
| `daily:N` | Every N days |
| `weekly:N` | Every N weeks |
| `monthly:N` | Every N months |
| `yearly:N` | Every N years |
| `weekly:MON` | Every Monday |
| `weekly:N:FRI` | Every N weeks on Friday |
| `monthly:2:TUE` | 2nd Tuesday of each month |

When a recurring task is completed it automatically reopens with the next due date.

### Notes

Notes are stored as `.md` files in a `Notes/` subdirectory alongside the task file. Notes can be standalone or linked to tasks.

- Create from the Notes view (`a`) or via the note picker (`n`) from any task
- Edit in the built-in editor with line numbers
- Link to tasks — linked tasks show a note indicator in the task list

## Configuration

Config is stored at `~/Library/Application Support/task-manager/config.md` (macOS) or `~/.config/task-manager/config.md` (Linux).

| Key | Description |
| --- | --- |
| `default-dir` | Default directory for task and note files |
| `default-view` | Starting view: `due`, `no-due-date`, `recurring`, `notes` |
| `group-by` | Default grouping: `agent`, `project`, `priority`, or `none` |
| `columns` | Comma-separated column list: `id,status,priority,title,due,created,agent,tags,project` |
| `mcp-public-url` | Public https URL of the remote MCP endpoint (see Remote MCP); the listener starts only when this and a passphrase are set |
| `agent-<name>` | Agent profile — maps a name to a project directory |

```sh
task config set default-dir ~/projects
task config set default-view due
task config set group-by agent
```

### Agent Profiles

Agent profiles associate a name with a project directory. When the TUI is launched from within that directory, the agent name is used to filter tasks assigned to that agent.

```
agent-myapp: ~/code/myapp
agent-work: ~/code/work-project
```

The most specific (longest-matching) directory wins when multiple profiles overlap.

## File Path Resolution

The task database is resolved in this order:

1. `--file <path>` CLI flag
2. `TASK_FILE` environment variable
3. `default-dir` config value → `<dir>/tasks.db`
4. `tasks.db` in the current directory

## Storage

Tasks are stored in a local SQLite database (`tasks.db`) — use the CLI or TUI for every read and write; don't edit it with a text editor or hand-written SQL. If a directory has an existing `tasks.md` (the old Markdown format) and no `tasks.db` yet, the first `task`/`task-tui` invocation in that directory migrates it automatically, once. The original `tasks.md` is left on disk afterward, untouched — the app just stops reading it going forward.

Task fields: `id`, `title`, `status`, `priority`, `tags`, `due_date`, `project`, `recurrence`, `notes`, `agent`, `effort`, `description`, `created`, `updated`.

Projects and tags are also stored on their own, in `projects` and `tags` tables, so one can exist before any task uses it and stays after its last task is gone. Tasks refer to them by name (case-insensitive), so the CLI and TUI keep working unchanged, and any name a task uses is registered automatically. Existing databases are filled in from their tasks the first time they are opened. The web app manages them through `GET`/`POST /api/projects` and `/api/tags`, and `DELETE /api/projects/:name` and `/api/tags/:name`. A delete also clears the name from every task that has it.

## Command Center Web

A browser-based companion to the `task` CLI/TUI.

**Development** (hot-reload frontend):
```sh
cargo run --bin task_server        # starts the API on http://127.0.0.1:4287
cd web && npm install && npm run dev   # starts Vite dev server, proxies /api to task_server
```

**Regular use** (single binary, built frontend):
```sh
cd web && npm install && npm run build   # produces web/dist/
cd .. && cargo run --release --bin task_server
# open http://127.0.0.1:4287
```

`task_server` resolves the task database the same way the CLI does (`--file`/`TASK_FILE`/`default-dir` config/`./tasks.db`). Override the port with `TASK_SERVER_PORT`. It binds to `127.0.0.1` only and validates the `Host` header on every request (including static file serving) to guard against DNS-rebinding attacks from other sites open in your browser — there's no other authentication, since this is a local, single-user tool.

**Known limitation:** `task_server`'s write handlers (add/edit/done/reopen/delete) serialize against each other with an in-process lock, so two browser tabs hitting the same running server can't race each other into a lost write or duplicate id. This does *not* extend across processes — editing the same `tasks.db` with the CLI or TUI while `task_server` is running is still uncoordinated, and whichever process saves last wins, same as before this change.

**What it shows.** The web UI has two views, switched by one toggle at the top (the choice is remembered):

- **Next** (the home view) is the queue of things that need you: reviews an agent wants approved, questions an agent asked, and tasks that are unassigned or assigned to `human`. They are one list, each row saying why it is there, ordered the way Next has always been: tasks missing an agent or due date first (by priority), then by due date and priority, oldest last, and tasks you have deferred below everything else. Tasks an agent is working on sit in a separate *Agents working* section, folded away until opened. The selected task is docked beside the queue with its conversation front and centre, so you can approve, request changes or answer without leaving the list; everything else about the task is behind a "Task details" fold (open by default for tasks still missing an agent or date). Approving, answering, requesting changes or marking done moves on to the next item. **Focus** (the button beside the view toggle, or `f`) narrows the queue to what can be worked right now: it hides deferred tasks, the agents' work, and anything due after today (overdue, due-today and undated tasks stay), and says how many it is hiding. It is remembered, and only affects Next.
- **All tasks** is the full table with filters (Today, This week, This month, This year, No due date, Recurring), grouping, and a slide-in inspector.

A thin strip along the top summarises agents (running means an open task in progress) and services (failing ones are surfaced), and opens the agent editor, the Services screen, Settings and the updater. On a phone the same two views are separate layouts: a stacked queue, a full-screen task you can swipe or step through, and a bottom sheet for status.

Shortcuts (`/` or ⌘K for the command palette, which lists them all): `j`/`k` move, `Enter` marks done, `a` adds a task, `z` defers (Next), `f` toggles Focus (Next), `e d p t A E` edit a field, `T N W M Q Y X` set the due date, `[`/`]` change the filter and `G` the grouping (All tasks). The agent-waiting banner in the inspector is still placeholder data. No drag-and-drop or in-browser note editing yet.

## Remote MCP (Claude Duet)

`task serve` can also run a second listener (`127.0.0.1:4289`, override with `TASK_MCP_PORT`) that speaks MCP over Streamable HTTP with OAuth, so Claude Duet (claude.ai or the phone app) can use Command Center as a custom connector. It starts only when `mcp-public-url` is configured (https) and a passphrase is set; otherwise it stays off. It serves only `/mcp`, `/register`, `/authorize`, `/token` and the two `/.well-known/oauth-*` documents, never `/api` or the web UI, and rejects any `Host` other than the configured public host. Tools run through the same in-process web router as the web UI, so lifecycle rules apply. Duet acts as the human, not as an agent profile; agents keep using the `task` CLI.

**Setup**

1. `task mcp set-passphrase` (prompts; at least 12 characters).
2. `task config set mcp-public-url https://omarchy.tail431c5d.ts.net:8443`, then restart `task serve`.
3. Run `tailscale funnel --bg --https=8443 http://127.0.0.1:4289` (`task mcp setup` prints this and the connector URL). Funnel must be enabled for the node in the tailnet policy file; that is a one-time step for the tailnet owner.
4. In Claude: Settings, Connectors, Add custom connector, URL `https://omarchy.tail431c5d.ts.net:8443/mcp`.
5. Approve on the consent page by entering the passphrase. Complete consent from Chrome and from Safari or your phone: it is unverified that the post-approval redirect survives the consent page's CSP `form-action`.

`task mcp status` shows whether the passphrase and URL are set, the number of registered clients and live access tokens, and whether the listener would start. `task mcp revoke` removes every token and registered client (the passphrase is kept).

**Unconfirmed: the `:8443` port.** Claude's docs say the server must be reachable on port 443; whether a connector URL with an explicit `:8443` is accepted has not been confirmed. The existing tailnet-only `tailscale serve` owns 443 on this machine, so this setup uses 8443. If Claude rejects the port, the fallback is to move the existing `serve` off 443 or use a different hostname, which is the owner's decision.

**Unconfirmed: the `Host` header through Funnel.** It is unverified that Tailscale Funnel forwards the public `Host` header to the backend. The listener rejects any other `Host` with 403, so if every request returns 403 after setup, that is the likely cause.

**Unconfirmed: the consent redirect in real browsers.** It is unverified in a real browser that the redirect after approval survives the consent page's CSP `form-action 'self' https://claude.ai https://claude.com`. Check it from Chrome and from Safari or a phone.

**Tools (16).** Read: `list_tasks`, `get_task`, `next_tasks`, `thread_show`, `list_notes`, `list_projects`, `list_people`, `service_runs`. Write: `add_task`, `edit_task` (also sets work status), `complete_task`, `reopen_task`, `thread_post` (answer, feedback, message or approve), `append_note`, `service_pause`, `service_resume`. There is no delete, no project or people editing, and no Todoist token access. `add_task` and `edit_task` do not accept `instructions` or `kind`; they return an error naming the field.

**Security notes**

- A connected Claude can assign tasks to agents (the `agent` field), and assigned tasks run on this machine with that agent's permissions. Only connect Claude on devices you trust. `instructions` and service creation are not available over MCP.
- `/register` is open (Claude registers itself) but accepts only the redirect URIs `https://claude.ai/api/mcp/auth_callback` and `https://claude.com/api/mcp/auth_callback` (loopback only when `TASK_MCP_ALLOW_LOCAL_REDIRECT=1`), and at most 20 clients exist at once.
- Wrong passphrases lock approvals out after 5 failures in 15 minutes. The counter is global, so anyone who can reach `/authorize` with a registered `client_id` (registration is open) can keep the owner locked out by guessing wrongly. This is a known design caveat. `task mcp status` does not show lockout state.
- `GET` and `DELETE` on `/mcp` return 405 without checking the bearer token.
- The consent page's `form-action` CSP is widened to claude.ai and claude.com so the post-approval redirect works.
- Access tokens last 1 hour; refresh tokens rotate and each is valid 30 days from issuance, so you re-consent roughly monthly if Claude has not refreshed in that time.

Smoke test against a built binary: `tests/mcp_smoke.sh` (uses `$TASK_BIN`, default `target/debug/task`).

## Running Tests

```sh
cargo test
```

Frontend: type-check and build, then unit and component tests (Vitest, including app-level tests against a faked API):
```sh
cd web && npm run build && npm test
```

End to end (a real `task serve` per test, the CLI playing the agent; build the frontend and `cargo build` first):
```sh
cd e2e && npm ci && npx playwright install chromium && npx playwright test
```

## License

MIT
