//! Who is working, and what they should work on. Everything here is independent of
//! which agent harness is calling: identity comes from an environment variable or the
//! working directory, and the work queue is derived purely from `tasks.db` and notes.

use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use serde_json::{json, Value};

use crate::thread::Kind;
use crate::task::{Status, Task, WorkStatus};

/// Environment variable a harness sets to say which agent profile it is running as.
pub const AGENT_ENV: &str = "TASK_AGENT";

pub type Profiles = [(String, String)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Env,
    WorkingDirectory,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Env => "TASK_AGENT",
            Source::WorkingDirectory => "working-directory",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    pub name: String,
    pub source: Source,
    /// The profile's configured directory, when the name matches a profile.
    pub dir: Option<String>,
}

/// The profile whose name equals `name`, ignoring ASCII case. Returns the profile's own
/// spelling, which is what tasks and note folders are keyed on.
pub fn canonical_name(profiles: &Profiles, name: &str) -> Option<String> {
    profiles.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(n, _)| n.clone())
}

/// `name` as the matching profile spells it, or `name` unchanged if there is no such profile.
pub fn resolve_name(profiles: &Profiles, name: &str) -> String {
    canonical_name(profiles, name).unwrap_or_else(|| name.to_string())
}

/// The agent a harness declared through `TASK_AGENT`, if any.
pub fn env_agent() -> Option<String> {
    std::env::var(AGENT_ENV).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// Identity resolution: `TASK_AGENT` wins, then the profile whose directory contains `cwd`.
pub fn identity(env: Option<&str>, config: &Path, cwd: &Path) -> Option<Identity> {
    let profiles = crate::config::list_agent_profiles_from(config);
    if let Some(requested) = env.map(str::trim).filter(|v| !v.is_empty()) {
        let name = resolve_name(&profiles, requested);
        let dir = profiles.iter().find(|(n, _)| *n == name).map(|(_, d)| d.clone());
        return Some(Identity { name, source: Source::Env, dir });
    }
    let name = crate::config::find_agent_for_cwd_from(config, cwd)?;
    let dir = profiles.iter().find(|(n, _)| *n == name).map(|(_, d)| d.clone());
    Some(Identity { name, source: Source::WorkingDirectory, dir })
}

pub fn instructions_slug(name: &str) -> String {
    crate::config::read_config_value(&format!("agent-{}-instructions", name))
        .unwrap_or_else(|| crate::note::slugify(name))
}

pub fn agent_dir(notes_dir: &Path, slug: &str) -> PathBuf {
    notes_dir.join("Agents").join(slug)
}

/// Standing instructions: `Notes/Agents/<slug>/instructions.md`, else the legacy
/// `Notes/Instructions/<slug>.md`.
pub fn read_instructions(notes_dir: &Path, name: &str) -> Option<String> {
    let slug = instructions_slug(name);
    [agent_dir(notes_dir, &slug).join("instructions.md"), notes_dir.join("Instructions").join(format!("{}.md", slug))]
        .iter()
        .find(|p| p.exists())
        .and_then(|p| crate::note::read_note(p).ok())
        .map(|n| n.body)
}

pub fn read_memory(notes_dir: &Path, name: &str) -> Option<String> {
    let path = agent_dir(notes_dir, &crate::note::slugify(name)).join("memory.md");
    crate::note::read_note(&path).ok().map(|n| n.body)
}

/// Why a task is in the queue, so a harness does not have to infer it from note contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pickup {
    /// Not started yet.
    New,
    /// Already `in-progress`; resume it.
    Continue,
    /// The human left feedback on the thread.
    ReviewFeedback,
    /// The human answered the `needs-input` question; the answer ends the thread.
    AnsweredQuestion,
    /// The human wrote to the agent while it was working; read the thread's last message.
    Message,
    /// A due service: do the run, then record it with `task service run`.
    ServiceRun,
}

impl Pickup {
    pub fn as_str(self) -> &'static str {
        match self {
            Pickup::New => "new",
            Pickup::Continue => "continue",
            Pickup::ReviewFeedback => "review_feedback",
            Pickup::AnsweredQuestion => "answered_question",
            Pickup::Message => "message",
            Pickup::ServiceRun => "service_run",
        }
    }
}

/// `last_human` is the kind of the thread's last section when the human wrote it
/// (see [`crate::thread::last_human_kind`]); `None` when the agent spoke last or there is no thread.
pub fn pickup_kind(task: &Task, last_human: Option<Kind>) -> Pickup {
    match task.work_status {
        Some(WorkStatus::ChangesRequested) if last_human == Some(Kind::Answer) => Pickup::AnsweredQuestion,
        Some(WorkStatus::ChangesRequested) => Pickup::ReviewFeedback,
        Some(WorkStatus::InProgress) if last_human == Some(Kind::Message) => Pickup::Message,
        Some(WorkStatus::InProgress) => Pickup::Continue,
        None | Some(WorkStatus::Failing) if task.is_service() => Pickup::ServiceRun,
        _ if last_human == Some(Kind::Message) => Pickup::Message,
        _ => Pickup::New,
    }
}

/// Open tasks assigned to `agent` (case-insensitive) that are ready to be worked now, in
/// the order they should be worked: earliest due date first (none last), then priority.
///
/// Excluded: tasks already handed back (`waiting-for-review`, `complete`), tasks blocked
/// on the human (`needs-input` — the web UI moves them to `changes-requested` once
/// answered), recurring tasks (and services) that are not due yet, and paused services.
pub fn eligible<'a>(tasks: &'a [Task], agent: &str, today: NaiveDate) -> Vec<&'a Task> {
    let ready: Vec<&Task> = tasks
        .iter()
        .filter(|t| t.status == Status::Open)
        .filter(|t| !(t.is_service() && t.paused))
        .filter(|t| t.agent.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(agent)))
        // Handed to a person: never an agent's work, even if a writer left an agent on it too.
        .filter(|t| t.delegate.is_none())
        .filter(|t| !matches!(t.work_status, Some(WorkStatus::WaitingForReview | WorkStatus::NeedsInput)))
        .filter(|t| t.recurrence.is_none() || t.due_date.is_none_or(|d| d <= today))
        .collect();
    crate::commands::sort_by_due_then_priority(ready)
}

pub struct QueueEntry<'a> {
    pub task: &'a Task,
    pub pickup: Pickup,
    /// The conversation with the human (old review/question notes merged in), or `None`.
    pub thread: Option<String>,
    /// The human wrote last: there is something the agent has not answered.
    pub unread: bool,
    /// Linked notes other than the thread.
    pub notes: Vec<crate::note::Note>,
}

pub fn queue_entry<'a>(task: &'a Task, notes_dir: &Path) -> QueueEntry<'a> {
    let view = crate::thread::view(notes_dir, task.id);
    let last_human = view.as_ref().and_then(|v| crate::thread::last_human_kind(&v.sections));
    let hidden = [
        crate::thread::slug(task.id),
        crate::thread::legacy_review_slug(task.id),
        crate::thread::legacy_question_slug(task.id),
    ];
    let notes = task
        .notes
        .iter()
        .filter(|s| !hidden.contains(s))
        .filter_map(|s| crate::note::read_note(&notes_dir.join(format!("{}.md", s))).ok())
        .collect();
    QueueEntry {
        pickup: pickup_kind(task, last_human),
        task,
        unread: last_human.is_some(),
        thread: view.map(|v| v.body),
        notes,
    }
}

pub fn entry_json(e: &QueueEntry) -> Value {
    json!({
        "task": e.task,
        "pickup": e.pickup.as_str(),
        "thread": e.thread,
        "unread": e.unread,
        // Deprecated aliases of `thread`, so harnesses written against the old shape keep working.
        "review_thread": e.thread,
        "question": e.thread,
        "notes": e.notes.iter().map(|n| json!({"slug": n.slug, "title": n.title, "body": n.body})).collect::<Vec<_>>(),
    })
}

/// The whole work queue for `agent`: its standing instructions and memory plus the
/// tasks to work, ready to hand to any harness.
pub fn queue_json(agent: &str, notes_dir: &Path, tasks: &[&Task], people: &[crate::db::Person], limit: Option<usize>) -> Value {
    let entries: Vec<Value> =
        tasks.iter().take(limit.unwrap_or(usize::MAX)).map(|t| entry_json(&queue_entry(t, notes_dir))).collect();
    json!({
        "agent": agent,
        "instructions": read_instructions(notes_dir, agent),
        "memory": read_memory(notes_dir, agent),
        "people": people,
        "tasks": entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::task::{Priority, Recurrence};
    use chrono::Utc;
    use std::fs;
    use tempfile::tempdir;

    fn task(id: u32, agent: &str) -> Task {
        Task {
            id,
            title: format!("task {}", id),
            status: Status::Open,
            priority: Priority::Medium,
            tags: vec![],
            created: Utc::now(),
            updated: None,
            description: None,
            instructions: None,
            due_date: None,
            project: None,
            recurrence: None,
            notes: vec![],
            agent: Some(agent.to_string()),
            effort: None,
            work_status: None, kind: Default::default(), paused: false, quadrant: None, delegate: None, follow_up: None, deadline: None,
        }
    }

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 10, 6).unwrap()
    }

    #[test]
    fn canonical_name_ignores_case_and_returns_profile_spelling() {
        let profiles = vec![("Follow-up".to_string(), "/code/f".to_string())];
        assert_eq!(canonical_name(&profiles, "follow-up"), Some("Follow-up".to_string()));
        assert_eq!(canonical_name(&profiles, "FOLLOW-UP"), Some("Follow-up".to_string()));
        assert_eq!(canonical_name(&profiles, "other"), None);
        assert_eq!(resolve_name(&profiles, "other"), "other");
    }

    #[test]
    fn identity_prefers_env_over_working_directory() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("config.md");
        fs::write(&config, "agent-Writer: /code/writer\nagent-Reviewer: /code/reviewer\n").unwrap();

        let id = identity(Some("reviewer"), &config, Path::new("/code/writer/src")).unwrap();
        assert_eq!((id.name.as_str(), id.source), ("Reviewer", Source::Env));
        assert_eq!(id.dir.as_deref(), Some("/code/reviewer"));
    }

    #[test]
    fn identity_falls_back_to_working_directory_and_then_none() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("config.md");
        fs::write(&config, "agent-Writer: /code/writer\n").unwrap();

        let id = identity(None, &config, Path::new("/code/writer/src")).unwrap();
        assert_eq!((id.name.as_str(), id.source), ("Writer", Source::WorkingDirectory));
        assert!(identity(None, &config, Path::new("/elsewhere")).is_none());
        assert!(identity(Some("  "), &config, Path::new("/elsewhere")).is_none());
    }

    #[test]
    fn identity_accepts_an_env_name_with_no_profile() {
        let dir = tempdir().unwrap();
        let config = dir.path().join("config.md");
        fs::write(&config, "").unwrap();
        let id = identity(Some("adhoc"), &config, Path::new("/")).unwrap();
        assert_eq!((id.name.as_str(), id.dir), ("adhoc", None));
    }

    #[test]
    fn eligible_applies_the_work_agent_tasks_skip_rules() {
        let mut waiting = task(1, "Bot");
        waiting.work_status = Some(WorkStatus::WaitingForReview);
        let mut complete = task(2, "Bot");
        complete.work_status = "complete".parse().ok();
        let mut blocked = task(3, "Bot");
        blocked.work_status = Some(WorkStatus::NeedsInput);
        let mut future_recurring = task(4, "Bot");
        future_recurring.recurrence = Some("daily".parse::<Recurrence>().unwrap());
        future_recurring.due_date = Some(today() + chrono::Duration::days(2));
        let mut due_recurring = task(5, "Bot");
        due_recurring.recurrence = Some("daily".parse::<Recurrence>().unwrap());
        due_recurring.due_date = Some(today());
        let mut changes = task(6, "Bot");
        changes.work_status = Some(WorkStatus::ChangesRequested);
        let mut done = task(7, "Bot");
        done.status = Status::Done;
        let other = task(8, "Someone");
        let plain = task(9, "bot"); // different case, same agent

        let tasks = vec![waiting, complete, blocked, future_recurring, due_recurring, changes, done, other, plain];
        let ids: Vec<u32> = eligible(&tasks, "Bot", today()).iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![5, 6, 9]);
    }

    fn service(id: u32, agent: Option<&str>, due: NaiveDate) -> Task {
        let mut t = task(id, "Bot");
        t.agent = agent.map(str::to_string);
        t.kind = crate::task::TaskKind::Service;
        t.recurrence = Some("daily".parse::<Recurrence>().unwrap());
        t.due_date = Some(due);
        t
    }

    #[test]
    fn eligible_queues_due_and_failing_services_but_not_paused_future_or_unassigned() {
        let due = service(1, Some("Bot"), today());
        let mut paused = service(2, Some("Bot"), today());
        paused.paused = true;
        let mut failing = service(3, Some("Bot"), today());
        failing.work_status = Some(WorkStatus::Failing);
        let future = service(4, Some("Bot"), today() + chrono::Duration::days(1));
        let unassigned = service(5, None, today());

        let tasks = vec![due, paused, failing, future, unassigned];
        let queued = eligible(&tasks, "Bot", today());
        let ids: Vec<u32> = queued.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![1, 3]);
        assert!(queued.iter().all(|t| pickup_kind(t, None) == Pickup::ServiceRun));
    }

    #[test]
    fn service_pickup_defers_to_in_progress_and_review() {
        let mut s = service(1, Some("Bot"), today());
        s.work_status = Some(WorkStatus::InProgress);
        assert_eq!(pickup_kind(&s, None), Pickup::Continue);
        s.work_status = Some(WorkStatus::ChangesRequested);
        assert_eq!(pickup_kind(&s, None), Pickup::ReviewFeedback);
        assert_eq!(Pickup::ServiceRun.as_str(), "service_run");
    }

    #[test]
    fn eligible_orders_by_due_date_then_priority_with_undated_last() {
        let mut a = task(1, "Bot");
        a.priority = Priority::Low;
        a.due_date = Some(today());
        let mut b = task(2, "Bot");
        b.priority = Priority::Critical;
        b.due_date = Some(today());
        let mut c = task(3, "Bot");
        c.priority = Priority::Critical;
        let mut d = task(4, "Bot");
        d.priority = Priority::Low;
        d.due_date = Some(today() - chrono::Duration::days(3));
        let tasks = vec![a, b, c, d];
        let ids: Vec<u32> = eligible(&tasks, "Bot", today()).iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![4, 2, 1, 3]);
    }

    #[test]
    fn pickup_follows_who_spoke_last() {
        let mut t = task(1, "Bot");
        assert_eq!(pickup_kind(&t, None), Pickup::New);
        assert_eq!(pickup_kind(&t, Some(Kind::Message)), Pickup::Message);
        t.work_status = Some(WorkStatus::InProgress);
        assert_eq!(pickup_kind(&t, None), Pickup::Continue);
        assert_eq!(pickup_kind(&t, Some(Kind::Message)), Pickup::Message);
        t.work_status = Some(WorkStatus::ChangesRequested);
        assert_eq!(pickup_kind(&t, Some(Kind::Feedback)), Pickup::ReviewFeedback);
        assert_eq!(pickup_kind(&t, Some(Kind::Message)), Pickup::ReviewFeedback);
        assert_eq!(pickup_kind(&t, Some(Kind::Answer)), Pickup::AnsweredQuestion);
    }

    #[test]
    fn queue_entry_reads_the_thread_including_old_notes_and_hides_it_from_notes() {
        let dir = tempdir().unwrap();
        let write = |slug: &str, title: &str, body: &str| {
            crate::note::write_note(dir.path(), &crate::note::Note { slug: slug.into(), title: title.into(), body: body.into() }).unwrap();
        };
        write("task-1-review-thread", "Review", "## Feedback — 2026-10-06\n\nfix it");
        write("task-1-question", "Question", "which one?\n\n## Answer — 2026-10-30\n\nthe first");
        write("how-to", "How to", "steps");

        let mut t = task(1, "Bot");
        t.work_status = Some(WorkStatus::ChangesRequested);
        t.notes = vec!["task-1-review-thread".into(), "task-1-question".into(), "how-to".into(), "missing".into()];

        let e = queue_entry(&t, dir.path());
        assert_eq!(e.pickup, Pickup::AnsweredQuestion);
        assert!(e.unread);
        let thread = e.thread.unwrap();
        assert!(thread.contains("fix it") && thread.contains("the first") && thread.contains("which one?"));
        assert_eq!(e.notes.iter().map(|n| n.slug.as_str()).collect::<Vec<_>>(), vec!["how-to"]);
    }

    #[test]
    fn queue_json_has_a_stable_shape_and_honours_limit() {
        let dir = tempdir().unwrap();
        let tasks = vec![task(1, "Bot"), task(2, "Bot")];
        let refs: Vec<&Task> = tasks.iter().collect();
        let v = queue_json("Bot", dir.path(), &refs, &[], Some(1));
        assert_eq!(v["agent"], "Bot");
        assert!(v["instructions"].is_null() && v["memory"].is_null());
        assert_eq!(v["tasks"].as_array().unwrap().len(), 1);
        let first = &v["tasks"][0];
        assert_eq!(first["task"]["id"], 1);
        assert_eq!(first["pickup"], "new");
        assert!(first["thread"].is_null());
        assert!(first["review_thread"].is_null() && first["question"].is_null());
        assert_eq!(first["unread"], false);
        assert_eq!(first["notes"], json!([]));
    }
    #[test]
    fn queue_json_includes_people() {
        let dir = tempdir().unwrap();
        let people = vec![crate::db::Person { name: "Dana".into(), description: Some("Designer".into()) }];
        let v = queue_json("Bot", dir.path(), &[], &people, None);
        assert_eq!(v["people"][0]["name"], "Dana");
        assert_eq!(v["people"][0]["description"], "Designer");
    }

    #[test]
    fn delegated_task_is_never_eligible() {
        let mut t = task(1, "Bot");
        t.agent = None;
        t.delegate = Some("Dana".to_string());
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        assert!(eligible(&[t], "Bot", today).is_empty());
    }

    #[test]
    fn task_with_both_agent_and_delegate_is_not_eligible() {
        // The two fields should be exclusive, but a writer that bypasses the rule (the TUI,
        // an old client) must not make an agent work something handed to a person.
        let mut t = task(1, "Bot");
        t.delegate = Some("Dana".to_string());
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        assert!(eligible(&[t], "Bot", today).is_empty());
    }
}
