# Eisenhower quadrant and human delegation — design

## Intent
Mark wants to see what to do first and what to hand off. Today a task has one
`priority` axis and an `agent` field (`agent:human` = "mine"). Nothing expresses
"urgent but not important", and nothing records work handed to another person.

## Goals
- Rate each task on the Eisenhower matrix with a single enumerated field.
- Delegate a task to a named person, with a follow-up date.
- Maintain a list of people, each with a short description the agents can read.

## Non-goals / anti-goals
- No change to `priority`; it stays alongside the new field.
- No notifications, emails or reminders to the delegate. Follow-up is a date Mark sees.
- No person accounts or logins. People are labels, not users.
- Agents never delegate on their own (see below).

## Approaches
One sensible way: extend the existing task fields through every layer
(model, SQLite, CLI, server API, web UI, TUI, `AGENTS.md`). A separate
"tasks-for-people" system would duplicate assignment, filtering and the
Next queue, so it doesn't fit.

## Design
**Quadrant.** New optional enum `quadrant` on a task, set by the user:
`urgent-important`, `important`, `urgent`, `neither`. Unset by default.
(Mark's call: named by the two axes, not by action words like "do/schedule".)
Web: a picker on the task plus a filter and badge. CLI: `--quadrant <value>`.

**Delegation.** New optional `delegate` (a person's name, matched ignoring case,
like agent names) and `follow_up` (date). Rules:
- `delegate` and `agent` are mutually exclusive; setting one clears the other.
- `follow_up` is only meaningful with `delegate`; clearing `delegate` clears it.
- A delegated task is excluded from `task next` (agents) and from the human Next
  queue, and appears in a "Delegated" view grouped by person, ordered by follow-up date.
  Overdue follow-ups are highlighted.
- Delegate must be a name in the people list.
- Only a human may set `delegate` (same rule as `agent:human` today).

**People.** A `people` table: `name` (unique, case-insensitive), `description`
(short free text: who they are and what can be delegated to them). Managed in
web settings and via `task people add|list|edit|rm`. Removing a person with open
delegated tasks is refused. `task next --json` and `task people --json` include
the list so agents can read the descriptions and suggest delegation in a thread
message; they cannot set it.

**Docs.** Update `AGENTS.md` (fields, valid values, delegated rule) per `CLAUDE.md`.
New columns are added by migration; existing tasks are unaffected.

## Left to the builder
Exact CLI flag names beyond those above, UI placement, markdown-format
serialization of the new fields (follow `parser.rs` conventions), and TUI parity depth.
