# Task deadline field (design)

## Intent
Tasks have one date today, `due`, which in practice means "when I plan to do the work". Mark wants that
date to read as **Target date**, plus a new, separate, optional **Deadline**: when the task is actually due.

## Goals
- New optional `deadline` (`YYYY-MM-DD`) on tasks, independent of `due`.
- The existing `due` is relabelled "Target date" in all user-facing text (web, TUI, CLI help, AGENTS.md).
- Deadline is settable/clearable from CLI, web, TUI, REST API and MCP tools; shown in task lists/inspector,
  highlighted when overdue.

## Non-goals / anti-goals
- No rename of `--due`, `due_date`, the DB column, or the tasks.md key (agents and services rely on them).
- Deadline never affects `task next` ordering, recurrence, service scheduling or the review hand-off.
- Project `due` ("Deadline" in ProjectEditor) is untouched.

## Approaches considered
1. **Relabel only + new field (chosen by Mark).** Low risk to agents/services; code and UI vocab differ.
2. Full rename to `target_date`/`--target` with `--due` alias. Consistent names, but touches every agent
   prompt and service logic; rejected for risk.

## Design
- Task struct gets `deadline: Option<NaiveDate>`; serialized only when set (JSON omits when None).
- tasks.md metadata gets a `deadline` entry; parser/serializer round-trip it; older files without it still parse.
- DB: add nullable `deadline` column via migration.
- CLI: `task add/edit --deadline <date>`, cleared with an empty value/`--clear-deadline` matching how `--due`
  clears today. Past dates are allowed (unlike `--due`).
- Web/TUI: input next to the target date; overdue deadline styled as overdue.
- MCP `add_task`/`edit_task` and `PATCH /api/tasks/:id` accept `deadline`.
- Update AGENTS.md (field list, format, flag docs) and bump `format_version` if the serializer requires it.

## Left to the builder
Exact UI placement/styling, overdue colour token, and migration mechanics, following existing patterns.
