use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};
use chrono::{DateTime, NaiveDate, Utc};
use std::str::FromStr;
use std::fs;

use crate::task::{Effort, Priority, Quadrant, ProjectStatus, Recurrence, Status, Task, TaskFile, TaskKind, WorkStatus};

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS tasks (
    id          INTEGER PRIMARY KEY,
    title       TEXT NOT NULL,
    status      TEXT NOT NULL,
    priority    TEXT NOT NULL,
    tags        TEXT NOT NULL DEFAULT '',
    created     TEXT NOT NULL,
    updated     TEXT,
    description TEXT,
    due_date    TEXT,
    project     TEXT,
    recurrence  TEXT,
    notes       TEXT NOT NULL DEFAULT '',
    agent       TEXT,
    effort      TEXT
);
-- One row per recorded service run. No foreign key: write_all deletes and
-- reinserts every task row on each commit, and a cascade would wipe runs.
CREATE TABLE IF NOT EXISTS service_runs (
    id            INTEGER PRIMARY KEY,
    task_id       INTEGER NOT NULL,
    agent         TEXT,
    scheduled_for TEXT NOT NULL,
    ran_at        TEXT NOT NULL,
    result        TEXT NOT NULL,
    summary       TEXT
);
CREATE INDEX IF NOT EXISTS service_runs_task ON service_runs(task_id, ran_at);
CREATE TABLE IF NOT EXISTS projects (
    name TEXT PRIMARY KEY COLLATE NOCASE
);
CREATE TABLE IF NOT EXISTS tags (
    name TEXT PRIMARY KEY COLLATE NOCASE
);
CREATE TABLE IF NOT EXISTS people (
    name        TEXT PRIMARY KEY COLLATE NOCASE,
    description TEXT
);
";

/// One recorded run of a service (`task service run`).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ServiceRun {
    pub id: i64,
    pub task_id: u32,
    pub agent: Option<String>,
    pub scheduled_for: String,
    pub ran_at: String,
    pub result: String,
    pub summary: Option<String>,
}

pub fn resolve_file_path(flag: Option<&str>) -> PathBuf {
    resolve_file_path_inner(flag, crate::config::config_path().as_deref())
}

fn resolve_file_path_inner(flag: Option<&str>, config_path: Option<&Path>) -> PathBuf {
    if let Some(path) = flag {
        return PathBuf::from(path);
    }
    if let Ok(env_path) = std::env::var("TASK_FILE") {
        if !env_path.is_empty() {
            return PathBuf::from(env_path);
        }
    }
    if let Some(cfg_path) = config_path {
        if let Some(default_dir) = crate::config::read_config_value_from(cfg_path, "default-dir") {
            if !default_dir.is_empty() {
                return crate::config::expand_tilde(&default_dir).join("tasks.db");
            }
        }
    }
    PathBuf::from("tasks.db")
}

/// Resolves the directory Notes are stored under.
/// Uses the `notes-dir` config key if set, otherwise falls back to
/// `Notes/` alongside the resolved tasks.db path.
pub fn resolve_notes_dir(file_path: &Path) -> PathBuf {
    resolve_notes_dir_inner(file_path, crate::config::config_path().as_deref())
}

fn resolve_notes_dir_inner(file_path: &Path, config_path: Option<&Path>) -> PathBuf {
    if let Some(cfg_path) = config_path {
        if let Some(notes_dir) = crate::config::read_config_value_from(cfg_path, "notes-dir") {
            if !notes_dir.is_empty() {
                return crate::config::expand_tilde(&notes_dir);
            }
        }
    }
    file_path
        .parent()
        .unwrap_or(Path::new("."))
        .join("Notes")
}

fn open_conn(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open(path)
        .map_err(|e| format!("Failed to open {}: {}", path.display(), e))?;
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(|e| format!("Failed to set WAL mode: {}", e))?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| format!("Failed to set busy timeout: {}", e))?;
    conn.execute_batch(SCHEMA_SQL)
        .map_err(|e| format!("Failed to initialize schema: {}", e))?;
    // ALTER TABLE has no "ADD COLUMN IF NOT EXISTS" — this fails with a
    // "duplicate column" error on every database that already has the
    // column, which is the expected, common case. Any other failure here
    // (locked/corrupt file) will surface immediately on the next query
    // against `tasks` anyway, so discarding the error is safe.
    conn.execute("ALTER TABLE tasks ADD COLUMN work_status TEXT", [])
        .ok();
    conn.execute("ALTER TABLE tasks ADD COLUMN instructions TEXT", [])
        .ok();
    conn.execute("ALTER TABLE tasks ADD COLUMN kind TEXT", [])
        .ok();
    conn.execute("ALTER TABLE tasks ADD COLUMN paused INTEGER", [])
        .ok();
    conn.execute("ALTER TABLE tasks ADD COLUMN quadrant TEXT", [])
        .ok();
    conn.execute("ALTER TABLE tasks ADD COLUMN delegate TEXT", [])
        .ok();
    conn.execute("ALTER TABLE tasks ADD COLUMN follow_up TEXT", [])
        .ok();
    conn.execute("ALTER TABLE tasks ADD COLUMN deadline TEXT", [])
        .ok();
    for col in [
        "description TEXT",
        "status TEXT NOT NULL DEFAULT 'active'",
        "color TEXT",
        "default_agent TEXT",
        "due TEXT",
        "created TEXT",
        "updated TEXT",
    ] {
        conn.execute(&format!("ALTER TABLE projects ADD COLUMN {}", col), []).ok();
    }
    // `complete` is retired as a stored work status; it meant waiting-for-review.
    conn.execute("UPDATE tasks SET work_status = 'waiting-for-review' WHERE work_status = 'complete'", [])
        .map_err(|e| format!("Failed to migrate work status: {}", e))?;
    backfill_registries(&conn)?;
    Ok(conn)
}

/// Projects and tags live in their own tables; tasks reference them by name.
/// Databases created before those tables existed get them filled from the names
/// tasks already use. Runs only while a table is empty, so it is a no-op once seeded.
fn backfill_registries(conn: &Connection) -> Result<(), String> {
    let count = |table: &str| -> Result<i64, String> {
        conn.query_row(&format!("SELECT COUNT(*) FROM {}", table), [], |r| r.get(0))
            .map_err(|e| format!("Failed to count {}: {}", table, e))
    };
    if count("projects")? == 0 {
        conn.execute(
            "INSERT OR IGNORE INTO projects (name) SELECT DISTINCT project FROM tasks WHERE project IS NOT NULL AND project != ''",
            [],
        )
        .map_err(|e| format!("Failed to backfill projects: {}", e))?;
    }
    if count("tags")? == 0 {
        let mut stmt = conn
            .prepare("SELECT tags FROM tasks WHERE tags != ''")
            .map_err(|e| format!("Failed to read tags: {}", e))?;
        let rows: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| format!("Failed to read tags: {}", e))?
            .filter_map(|r| r.ok())
            .collect();
        for row in rows {
            for tag in text_to_list(&row) {
                conn.execute("INSERT OR IGNORE INTO tags (name) VALUES (?1)", params![tag])
                    .map_err(|e| format!("Failed to backfill tags: {}", e))?;
            }
        }
    }
    Ok(())
}

fn list_to_text(v: &[String]) -> String {
    v.join(",")
}

fn text_to_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn row_to_task(row: &rusqlite::Row) -> rusqlite::Result<Task> {
    let id: u32 = row.get(0)?;
    let title: String = row.get(1)?;
    let status_s: String = row.get(2)?;
    let priority_s: String = row.get(3)?;
    let tags_s: String = row.get(4)?;
    let created_s: String = row.get(5)?;
    let updated_s: Option<String> = row.get(6)?;
    let description: Option<String> = row.get(7)?;
    let due_s: Option<String> = row.get(8)?;
    let project: Option<String> = row.get(9)?;
    let recur_s: Option<String> = row.get(10)?;
    let notes_s: String = row.get(11)?;
    let agent: Option<String> = row.get(12)?;
    let effort_s: Option<String> = row.get(13)?;
    let work_status_s: Option<String> = row.get(14)?;
    let instructions: Option<String> = row.get(15)?;
    let kind_s: Option<String> = row.get(16)?;
    let paused: Option<i64> = row.get(17)?;
    let quadrant_s: Option<String> = row.get(18)?;
    let delegate: Option<String> = row.get(19)?;
    let follow_up_s: Option<String> = row.get(20)?;
    let deadline_s: Option<String> = row.get(21)?;

    Ok(Task {
        id,
        title,
        status: Status::from_str(&status_s).unwrap_or(Status::Open),
        priority: Priority::from_str(&priority_s).unwrap_or(Priority::Medium),
        tags: text_to_list(&tags_s),
        created: DateTime::parse_from_rfc3339(&created_s)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
        updated: updated_s
            .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
            .map(|dt| dt.with_timezone(&Utc)),
        description,
        instructions,
        due_date: due_s.and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()),
        project,
        recurrence: recur_s.and_then(|s| Recurrence::from_str(&s).ok()),
        notes: text_to_list(&notes_s),
        agent,
        effort: effort_s.and_then(|s| Effort::from_str(&s).ok()),
        work_status: work_status_s.and_then(|s| WorkStatus::from_str(&s).ok()),
        kind: kind_s.and_then(|s| TaskKind::from_str(&s).ok()).unwrap_or_default(),
        paused: paused.unwrap_or(0) != 0,
        quadrant: quadrant_s.and_then(|s| Quadrant::from_str(&s).ok()),
        delegate,
        follow_up: follow_up_s.and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()),
        deadline: deadline_s.and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()),
    })
}

fn insert_task_row(conn: &Connection, t: &Task) -> Result<(), String> {
    conn.execute(
        "INSERT INTO tasks (id, title, status, priority, tags, created, updated, description, due_date, project, recurrence, notes, agent, effort, work_status, instructions, kind, paused, quadrant, delegate, follow_up, deadline)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)",
        params![
            t.id,
            t.title,
            t.status.to_string(),
            t.priority.to_string(),
            list_to_text(&t.tags),
            t.created.to_rfc3339(),
            t.updated.map(|u| u.to_rfc3339()),
            t.description,
            t.due_date.map(|d| d.format("%Y-%m-%d").to_string()),
            t.project,
            t.recurrence.as_ref().map(|r| r.to_string()),
            list_to_text(&t.notes),
            t.agent,
            t.effort.as_ref().map(|e| e.to_string()),
            t.work_status.as_ref().map(|w| w.to_string()),
            t.instructions,
            t.is_service().then(|| t.kind.to_string()),
            t.paused.then_some(1i64),
            t.quadrant.map(|q| q.to_string()),
            t.delegate,
            t.follow_up.map(|d| d.format("%Y-%m-%d").to_string()),
            t.deadline.map(|d| d.format("%Y-%m-%d").to_string()),
        ],
    )
    .map_err(|e| format!("Failed to insert task {}: {}", t.id, e))?;
    Ok(())
}

fn migrate_from_markdown(db_path: &Path, conn: &mut Connection) -> Result<(), String> {
    let md_path = db_path.with_file_name("tasks.md");
    if !md_path.exists() {
        return Ok(());
    }
    let content = fs::read_to_string(&md_path)
        .map_err(|e| format!("Failed to read {} during migration: {}", md_path.display(), e))?;
    if content.trim().is_empty() {
        return Ok(());
    }
    let task_file = crate::parser::parse(&content, false).map_err(|errors| {
        let msgs: Vec<String> = errors.iter().map(|e| e.to_string()).collect();
        format!("Failed to migrate {}: {}", md_path.display(), msgs.join("\n"))
    })?;
    let tx = conn
        .transaction()
        .map_err(|e| format!("Failed to start migration transaction: {}", e))?;
    for t in &task_file.tasks {
        insert_task_row(&tx, t)?;
    }
    tx.commit()
        .map_err(|e| format!("Failed to commit migration transaction: {}", e))?;
    Ok(())
}

fn load_from_conn(conn: &Connection) -> Result<TaskFile, String> {
    let mut stmt = conn
        .prepare("SELECT id, title, status, priority, tags, created, updated, description, due_date, project, recurrence, notes, agent, effort, work_status, instructions, kind, paused, quadrant, delegate, follow_up, deadline FROM tasks ORDER BY id")
        .map_err(|e| format!("Failed to prepare query: {}", e))?;
    let rows = stmt
        .query_map([], row_to_task)
        .map_err(|e| format!("Failed to query tasks: {}", e))?;

    let mut tasks = Vec::new();
    for row in rows {
        tasks.push(row.map_err(|e| format!("Failed to read task row: {}", e))?);
    }

    let mut task_file = TaskFile::new();
    let max_id = tasks.iter().map(|t| t.id).max().unwrap_or(0);
    task_file.next_id = max_id + 1;
    task_file.tasks = tasks;
    Ok(task_file)
}

fn open_migrated(path: &Path) -> Result<Connection, String> {
    let needs_migration = !path.exists();
    let mut conn = open_conn(path)?;
    if needs_migration {
        migrate_from_markdown(path, &mut conn)?;
    }
    Ok(conn)
}

/// Read-only snapshot. Never write this back with `save`; use `begin` for any
/// read-modify-write so concurrent writers cannot lose each other's changes.
pub fn load(path: &Path) -> Result<TaskFile, String> {
    load_from_conn(&open_migrated(path)?)
}

/// Tasks plus the data version they were read at, from one consistent snapshot.
pub fn load_versioned(path: &Path) -> Result<(TaskFile, i64), String> {
    let conn = open_migrated(path)?;
    conn.execute_batch("BEGIN")
        .map_err(|e| format!("Failed to start read transaction: {}", e))?;
    let result = load_from_conn(&conn).and_then(|tf| Ok((tf, read_version(&conn)?)));
    let _ = conn.execute_batch("ROLLBACK");
    result
}

fn read_version(conn: &Connection) -> Result<i64, String> {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| format!("Failed to read data version: {}", e))
}

/// Change counter bumped by every committed write. Unlike the file's mtime it is
/// reliable in WAL mode (where the main file is not touched on each commit).
pub fn version(path: &Path) -> Result<i64, String> {
    read_version(&open_migrated(path)?)
}

fn write_all(conn: &Connection, task_file: &TaskFile, next_version: i64) -> Result<(), String> {
    conn.execute("DELETE FROM tasks", [])
        .map_err(|e| format!("Failed to clear tasks: {}", e))?;
    for t in &task_file.tasks {
        insert_task_row(conn, t)?;
        // Anything a task references (including names set by the CLI or TUI) is
        // registered, so the registries are always a superset of what is in use.
        if let Some(p) = t.project.as_deref().filter(|p| !p.is_empty()) {
            conn.execute("INSERT OR IGNORE INTO projects (name) VALUES (?1)", params![p])
                .map_err(|e| format!("Failed to register project: {}", e))?;
        }
        for tag in &t.tags {
            conn.execute("INSERT OR IGNORE INTO tags (name) VALUES (?1)", params![tag])
                .map_err(|e| format!("Failed to register tag: {}", e))?;
        }
    }
    conn.execute_batch(&format!("PRAGMA user_version = {}", next_version))
        .map_err(|e| format!("Failed to bump data version: {}", e))
}

/// A read-modify-write transaction. `begin` takes SQLite's write lock *before*
/// reading, so no other process can commit between our read and our `commit`.
/// Dropping without `commit` rolls everything back.
pub struct TaskTxn {
    conn: Connection,
    task_file: TaskFile,
    version: i64,
    finished: bool,
}

pub fn begin(path: &Path) -> Result<TaskTxn, String> {
    let conn = open_migrated(path)?;
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| format!("Failed to lock {}: {}", path.display(), e))?;
    let mut txn = TaskTxn { conn, task_file: TaskFile::new(), version: 0, finished: false };
    txn.task_file = load_from_conn(&txn.conn)?;
    txn.version = read_version(&txn.conn)?;
    Ok(txn)
}

impl TaskTxn {
    /// The data version this transaction read, as returned by `db::version`.
    pub fn version(&self) -> i64 {
        self.version
    }

    /// Record a service run inside this transaction; it is dropped if the
    /// transaction is rolled back.
    pub fn insert_run(&self, run: &ServiceRun) -> Result<i64, String> {
        insert_run(&self.conn, run)
    }

    /// Delete every run of `task_id` inside this transaction.
    pub fn delete_runs(&self, task_id: u32) -> Result<(), String> {
        delete_runs(&self.conn, task_id)
    }

    pub fn commit(mut self) -> Result<(), String> {
        write_all(&self.conn, &self.task_file, self.version + 1)?;
        self.conn
            .execute_batch("COMMIT")
            .map_err(|e| format!("Failed to commit transaction: {}", e))?;
        self.finished = true;
        Ok(())
    }
}

impl Drop for TaskTxn {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
    }
}

impl std::ops::Deref for TaskTxn {
    type Target = TaskFile;
    fn deref(&self) -> &TaskFile {
        &self.task_file
    }
}

impl std::ops::DerefMut for TaskTxn {
    fn deref_mut(&mut self) -> &mut TaskFile {
        &mut self.task_file
    }
}

fn insert_run(conn: &Connection, run: &ServiceRun) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO service_runs (task_id, agent, scheduled_for, ran_at, result, summary)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![run.task_id, run.agent, run.scheduled_for, run.ran_at, run.result, run.summary],
    )
    .map_err(|e| format!("Failed to record run for task {}: {}", run.task_id, e))?;
    Ok(conn.last_insert_rowid())
}

fn delete_runs(conn: &Connection, task_id: u32) -> Result<(), String> {
    conn.execute("DELETE FROM service_runs WHERE task_id = ?1", params![task_id])
        .map_err(|e| format!("Failed to delete runs for task {}: {}", task_id, e))?;
    Ok(())
}

fn row_to_run(row: &rusqlite::Row) -> rusqlite::Result<ServiceRun> {
    Ok(ServiceRun {
        id: row.get(0)?,
        task_id: row.get(1)?,
        agent: row.get(2)?,
        scheduled_for: row.get(3)?,
        ran_at: row.get(4)?,
        result: row.get(5)?,
        summary: row.get(6)?,
    })
}

/// Runs of one service, newest first. `before` is a run id to page from.
pub fn list_runs(path: &Path, task_id: u32, limit: usize, before: Option<i64>) -> Result<Vec<ServiceRun>, String> {
    let conn = open_migrated(path)?;
    let mut stmt = conn
        .prepare(
            "SELECT id, task_id, agent, scheduled_for, ran_at, result, summary FROM service_runs
             WHERE task_id = ?1 AND id < ?2 ORDER BY id DESC LIMIT ?3",
        )
        .map_err(|e| format!("Failed to prepare runs query: {}", e))?;
    let rows = stmt
        .query_map(params![task_id, before.unwrap_or(i64::MAX), limit as i64], row_to_run)
        .map_err(|e| format!("Failed to query runs: {}", e))?;
    rows.map(|r| r.map_err(|e| format!("Failed to read run row: {}", e))).collect()
}

/// Newest run of each service plus its run count, keyed by task id.
pub fn run_summaries(path: &Path) -> Result<std::collections::HashMap<u32, (ServiceRun, i64)>, String> {
    let conn = open_migrated(path)?;
    let mut stmt = conn
        .prepare(
            "SELECT r.id, r.task_id, r.agent, r.scheduled_for, r.ran_at, r.result, r.summary, c.n
             FROM service_runs r
             JOIN (SELECT task_id, MAX(id) AS last, COUNT(*) AS n FROM service_runs GROUP BY task_id) c
               ON r.id = c.last",
        )
        .map_err(|e| format!("Failed to prepare runs query: {}", e))?;
    let rows = stmt
        .query_map([], |row| Ok((row_to_run(row)?, row.get::<_, i64>(7)?)))
        .map_err(|e| format!("Failed to query runs: {}", e))?;
    let mut out = std::collections::HashMap::new();
    for r in rows {
        let (run, n) = r.map_err(|e| format!("Failed to read run row: {}", e))?;
        out.insert(run.task_id, (run, n));
    }
    Ok(out)
}

/// The newest run of one service, if any.
pub fn last_run(path: &Path, task_id: u32) -> Result<Option<ServiceRun>, String> {
    Ok(list_runs(path, task_id, 1, None)?.into_iter().next())
}

/// Which registry a name belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Registry {
    Project,
    Tag,
}

impl Registry {
    fn table(self) -> &'static str {
        match self {
            Registry::Project => "projects",
            Registry::Tag => "tags",
        }
    }
}

fn clean_name(registry: Registry, name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Name must not be empty".to_string());
    }
    if registry == Registry::Tag && name.contains(',') {
        return Err("Tag names must not contain commas".to_string());
    }
    Ok(name.to_string())
}

/// All registered projects or tags, alphabetical (case-insensitive).
pub fn list_names(path: &Path, registry: Registry) -> Result<Vec<String>, String> {
    let conn = open_migrated(path)?;
    let mut stmt = conn
        .prepare(&format!("SELECT name FROM {} ORDER BY name COLLATE NOCASE", registry.table()))
        .map_err(|e| format!("Failed to prepare query: {}", e))?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| format!("Failed to query {}: {}", registry.table(), e))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("Failed to read {}: {}", registry.table(), e))
}

/// Registers a name. Returns the stored spelling (the existing one if it was already registered).
pub fn create_name(path: &Path, registry: Registry, name: &str) -> Result<String, String> {
    let name = clean_name(registry, name)?;
    let conn = open_migrated(path)?;
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| format!("Failed to lock {}: {}", path.display(), e))?;
    let result = (|| {
        conn.execute(&format!("INSERT OR IGNORE INTO {} (name) VALUES (?1)", registry.table()), params![name])
            .map_err(|e| format!("Failed to create {}: {}", registry.table(), e))?;
        let stored: String = conn
            .query_row(&format!("SELECT name FROM {} WHERE name = ?1", registry.table()), params![name], |r| r.get(0))
            .map_err(|e| format!("Failed to read back {}: {}", registry.table(), e))?;
        let next = read_version(&conn)? + 1;
        conn.execute_batch(&format!("PRAGMA user_version = {}", next))
            .map_err(|e| format!("Failed to bump data version: {}", e))?;
        Ok(stored)
    })();
    finish(&conn, result)
}

/// Deletes a project or tag and removes it from every task that uses it, atomically.
/// Returns false if no such name was registered.
pub fn delete_name(path: &Path, registry: Registry, name: &str) -> Result<bool, String> {
    let mut txn = begin(path)?;
    let mut existed = txn
        .conn
        .execute(&format!("DELETE FROM {} WHERE name = ?1", registry.table()), params![name])
        .map_err(|e| format!("Failed to delete from {}: {}", registry.table(), e))?
        > 0;
    for t in txn.task_file.tasks.iter_mut() {
        match registry {
            Registry::Project => {
                if t.project.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(name)) {
                    t.project = None;
                    existed = true;
                }
            }
            Registry::Tag => {
                let before = t.tags.len();
                t.tags.retain(|x| !x.eq_ignore_ascii_case(name));
                existed |= t.tags.len() != before;
            }
        }
    }
    if !existed {
        return Ok(false); // dropping the transaction rolls it back
    }
    txn.commit()?;
    Ok(true)
}

/// A person tasks can be delegated to. `description` tells agents who they are
/// and what can be handed to them.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Person {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

fn row_to_person(row: &rusqlite::Row) -> rusqlite::Result<Person> {
    Ok(Person { name: row.get(0)?, description: row.get(1)? })
}

fn read_person(conn: &Connection, name: &str) -> Result<Option<Person>, String> {
    conn.query_row("SELECT name, description FROM people WHERE name = ?1", params![name.trim()], row_to_person)
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            e => Err(format!("Failed to read person: {}", e)),
        })
}

/// All people, alphabetical (case-insensitive).
pub fn list_people(path: &Path) -> Result<Vec<Person>, String> {
    let conn = open_migrated(path)?;
    let mut stmt = conn
        .prepare("SELECT name, description FROM people ORDER BY name COLLATE NOCASE")
        .map_err(|e| format!("Failed to prepare query: {}", e))?;
    let rows = stmt.query_map([], row_to_person).map_err(|e| format!("Failed to query people: {}", e))?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| format!("Failed to read people: {}", e))
}

/// The person called `name` (any case), with their stored spelling.
pub fn get_person(path: &Path, name: &str) -> Result<Option<Person>, String> {
    read_person(&open_migrated(path)?, name)
}

fn clean_person_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Name must not be empty".to_string());
    }
    Ok(name.to_string())
}

pub fn create_person(path: &Path, name: &str, description: Option<&str>) -> Result<Person, String> {
    let name = clean_person_name(name)?;
    let description = description.map(str::trim).filter(|d| !d.is_empty()).map(str::to_string);
    let conn = open_migrated(path)?;
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| format!("Failed to lock {}: {}", path.display(), e))?;
    let result = (|| {
        if read_person(&conn, &name)?.is_some() {
            return Err(format!("Person '{}' already exists", name));
        }
        conn.execute("INSERT INTO people (name, description) VALUES (?1, ?2)", params![name, description])
            .map_err(|e| format!("Failed to create person: {}", e))?;
        let next = read_version(&conn)? + 1;
        conn.execute_batch(&format!("PRAGMA user_version = {}", next))
            .map_err(|e| format!("Failed to bump data version: {}", e))?;
        Ok(Person { name, description })
    })();
    finish(&conn, result)
}

/// Renames and/or re-describes a person (an empty description clears it). A rename
/// rewrites `delegate` on their tasks. `None` if no such person.
pub fn update_person(path: &Path, name: &str, new_name: Option<&str>, description: Option<&str>) -> Result<Option<Person>, String> {
    let mut txn = begin(path)?;
    let Some(existing) = read_person(&txn.conn, name)? else {
        return Ok(None);
    };
    let new_name = match new_name {
        Some(n) => clean_person_name(n)?,
        None => existing.name.clone(),
    };
    if !new_name.eq_ignore_ascii_case(&existing.name) && read_person(&txn.conn, &new_name)?.is_some() {
        return Err(format!("Person '{}' already exists", new_name));
    }
    let description = match description {
        Some(d) => Some(d.trim().to_string()).filter(|d| !d.is_empty()),
        None => existing.description.clone(),
    };
    txn.conn
        .execute(
            "UPDATE people SET name = ?1, description = ?2 WHERE name = ?3",
            params![new_name, description, existing.name],
        )
        .map_err(|e| format!("Failed to update person: {}", e))?;
    for t in txn.task_file.tasks.iter_mut() {
        if t.delegate.as_deref().is_some_and(|d| d.eq_ignore_ascii_case(&existing.name)) {
            t.delegate = Some(new_name.clone());
        }
    }
    txn.commit()?;
    Ok(Some(Person { name: new_name, description }))
}

/// Deletes a person. Refused while an open task is delegated to them.
/// Returns false if no such person.
pub fn delete_person(path: &Path, name: &str) -> Result<bool, String> {
    let txn = begin(path)?;
    let Some(existing) = read_person(&txn.conn, name)? else {
        return Ok(false);
    };
    let open = txn
        .task_file
        .tasks
        .iter()
        .filter(|t| t.status == Status::Open && t.delegate.as_deref().is_some_and(|d| d.eq_ignore_ascii_case(&existing.name)))
        .count();
    if open > 0 {
        return Err(format!("{} has {} open delegated task(s); take them back or reassign them first", existing.name, open));
    }
    txn.conn
        .execute("DELETE FROM people WHERE name = ?1", params![existing.name])
        .map_err(|e| format!("Failed to delete person: {}", e))?;
    txn.commit()?;
    Ok(true)
}

/// A project with its metadata. Tasks reference it by `name`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Project {
    pub name: String,
    pub description: Option<String>,
    pub status: ProjectStatus,
    pub color: Option<String>,
    pub default_agent: Option<String>,
    /// `YYYY-MM-DD`.
    pub due: Option<String>,
    pub created: Option<String>,
    pub updated: Option<String>,
}

/// Fields to change on a project. `None` leaves a field alone; for the text
/// fields an empty string clears it. `name` renames the project.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct ProjectPatch {
    pub name: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub color: Option<String>,
    pub default_agent: Option<String>,
    pub due: Option<String>,
}

/// Named colors a project may use; `#rrggbb` is also accepted.
pub const PROJECT_COLORS: &[&str] = &["red", "orange", "yellow", "green", "teal", "blue", "purple", "pink", "gray"];

fn now_stamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn blank_to_none(s: &str) -> Option<String> {
    let s = s.trim();
    if s.is_empty() { None } else { Some(s.to_string()) }
}

fn validate_color(c: &str) -> Result<String, String> {
    let lower = c.to_lowercase();
    let is_hex = lower.len() == 7 && lower.starts_with('#') && lower[1..].chars().all(|ch| ch.is_ascii_hexdigit());
    if is_hex || PROJECT_COLORS.contains(&lower.as_str()) {
        Ok(lower)
    } else {
        Err(format!("Invalid color: '{}'. Use #rrggbb or one of: {}", c, PROJECT_COLORS.join(", ")))
    }
}

fn validate_project_due(d: &str) -> Result<String, String> {
    chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d")
        .map(|d| d.format("%Y-%m-%d").to_string())
        .map_err(|_| format!("Invalid date: '{}'. Expected YYYY-MM-DD.", d))
}

/// Validates `patch` against `base` and returns the resulting project.
/// Does not touch `created`/`updated`.
fn apply_patch(base: &Project, patch: &ProjectPatch) -> Result<Project, String> {
    let mut p = base.clone();
    if let Some(n) = &patch.name {
        p.name = clean_name(Registry::Project, n)?;
    }
    if let Some(d) = &patch.description {
        p.description = blank_to_none(d);
    }
    if let Some(s) = &patch.status {
        p.status = s.parse()?;
    }
    if let Some(c) = &patch.color {
        p.color = blank_to_none(c).map(|c| validate_color(&c)).transpose()?;
    }
    if let Some(a) = &patch.default_agent {
        p.default_agent = blank_to_none(a);
    }
    if let Some(d) = &patch.due {
        p.due = blank_to_none(d).map(|d| validate_project_due(&d)).transpose()?;
    }
    Ok(p)
}

const PROJECT_COLUMNS: &str = "name, description, status, color, default_agent, due, created, updated";

fn row_to_project(row: &rusqlite::Row) -> rusqlite::Result<Project> {
    let status: String = row.get(2)?;
    Ok(Project {
        name: row.get(0)?,
        description: row.get(1)?,
        status: status.parse().unwrap_or_default(),
        color: row.get(3)?,
        default_agent: row.get(4)?,
        due: row.get(5)?,
        created: row.get(6)?,
        updated: row.get(7)?,
    })
}

fn read_project(conn: &Connection, name: &str) -> Result<Option<Project>, String> {
    use rusqlite::OptionalExtension;
    conn.query_row(
        &format!("SELECT {} FROM projects WHERE name = ?1", PROJECT_COLUMNS),
        params![name.trim()],
        row_to_project,
    )
    .optional()
    .map_err(|e| format!("Failed to read project: {}", e))
}

/// Every project with its metadata, alphabetical. Archived ones only when `include_archived`.
pub fn list_projects(path: &Path, include_archived: bool) -> Result<Vec<Project>, String> {
    let conn = open_migrated(path)?;
    let mut stmt = conn
        .prepare(&format!("SELECT {} FROM projects ORDER BY name COLLATE NOCASE", PROJECT_COLUMNS))
        .map_err(|e| format!("Failed to prepare query: {}", e))?;
    let rows = stmt
        .query_map([], row_to_project)
        .map_err(|e| format!("Failed to query projects: {}", e))?;
    let all = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("Failed to read projects: {}", e))?;
    Ok(all.into_iter().filter(|p| include_archived || p.status != ProjectStatus::Archived).collect())
}

pub fn get_project(path: &Path, name: &str) -> Result<Option<Project>, String> {
    read_project(&open_migrated(path)?, name)
}

/// Registers a project with metadata. If the name is already registered the existing
/// project is returned unchanged (same as `create_name`).
pub fn create_project(path: &Path, patch: &ProjectPatch) -> Result<Project, String> {
    let name = patch.name.as_deref().unwrap_or("");
    let mut meta = patch.clone();
    meta.name = None;
    let name = clean_name(Registry::Project, name)?;
    let conn = open_migrated(path)?;
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| format!("Failed to lock {}: {}", path.display(), e))?;
    let result = (|| {
        if let Some(existing) = read_project(&conn, &name)? {
            return Ok(existing);
        }
        let base = Project {
            name: name.clone(),
            description: None,
            status: ProjectStatus::Active,
            color: None,
            default_agent: None,
            due: None,
            created: None,
            updated: None,
        };
        let mut p = apply_patch(&base, &meta)?;
        let now = now_stamp();
        p.created = Some(now.clone());
        p.updated = Some(now);
        conn.execute(
            &format!("INSERT INTO projects ({}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)", PROJECT_COLUMNS),
            params![p.name, p.description, p.status.to_string(), p.color, p.default_agent, p.due, p.created, p.updated],
        )
        .map_err(|e| format!("Failed to create project: {}", e))?;
        let next = read_version(&conn)? + 1;
        conn.execute_batch(&format!("PRAGMA user_version = {}", next))
            .map_err(|e| format!("Failed to bump data version: {}", e))?;
        Ok(p)
    })();
    finish(&conn, result)
}

/// Applies `patch` to a project. A new `name` renames it and every task using it,
/// atomically. Returns `None` if no such project is registered.
pub fn update_project(path: &Path, name: &str, patch: &ProjectPatch) -> Result<Option<Project>, String> {
    let mut txn = begin(path)?;
    let Some(existing) = read_project(&txn.conn, name)? else {
        return Ok(None);
    };
    let mut updated = apply_patch(&existing, patch)?;
    updated.updated = Some(now_stamp());
    let renamed = updated.name != existing.name;
    if renamed && !updated.name.eq_ignore_ascii_case(&existing.name) && read_project(&txn.conn, &updated.name)?.is_some() {
        return Err(format!("Project '{}' already exists", updated.name));
    }
    txn.conn
        .execute(
            "UPDATE projects SET name = ?1, description = ?2, status = ?3, color = ?4, default_agent = ?5, due = ?6, updated = ?7 WHERE name = ?8",
            params![updated.name, updated.description, updated.status.to_string(), updated.color, updated.default_agent, updated.due, updated.updated, existing.name],
        )
        .map_err(|e| format!("Failed to update project: {}", e))?;
    if renamed {
        for t in txn.task_file.tasks.iter_mut() {
            if t.project.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(&existing.name)) {
                t.project = Some(updated.name.clone());
            }
        }
    }
    txn.commit()?;
    Ok(Some(updated))
}

fn finish<T>(conn: &Connection, result: Result<T, String>) -> Result<T, String> {
    match result {
        Ok(v) => {
            conn.execute_batch("COMMIT").map_err(|e| format!("Failed to commit transaction: {}", e))?;
            Ok(v)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// Unconditionally replaces every task. Last writer wins, so only use it to seed
/// a database; read-modify-write code must go through `begin`.
pub fn save(path: &Path, task_file: &TaskFile) -> Result<(), String> {
    let mut conn = open_conn(path)?;
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| format!("Failed to start transaction: {}", e))?;
    let next_version = read_version(&tx)? + 1;
    write_all(&tx, task_file, next_version)?;
    tx.commit()
        .map_err(|e| format!("Failed to commit transaction: {}", e))?;
    Ok(())
}

pub fn backup_daily(path: &Path) {
    if !path.exists() {
        return;
    }
    let parent = match path.parent() {
        Some(p) => p,
        None => return,
    };
    let backup_dir = parent.join(".backups");
    if fs::create_dir_all(&backup_dir).is_err() {
        return;
    }
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let backup_path = backup_dir.join(format!("tasks-{}.db", today));
    // VACUUM INTO refuses to overwrite an existing file.
    let _ = fs::remove_file(&backup_path);

    if let Ok(conn) = Connection::open(path) {
        let _ = conn.execute("VACUUM INTO ?1", params![backup_path.to_string_lossy()]);
    }

    // Prune: keep only the 7 most recent backups.
    let entries = match fs::read_dir(&backup_dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut backups: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("tasks-") && name.ends_with(".db") {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    backups.sort();
    if backups.len() > 7 {
        let to_remove = backups.len() - 7;
        for name in &backups[..to_remove] {
            let _ = fs::remove_file(backup_dir.join(name));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use std::env;

    #[test]
    fn concurrent_begin_commit_loses_no_updates() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let mut seed = TaskFile::new();
        seed.tasks = (1..=4).map(|i| sample_task(i, &format!("task {}", i))).collect();
        save(&path, &seed).unwrap();

        // Each thread edits a different task and adds one. With a plain load/save
        // pair, overlapping threads overwrite each other's rows.
        let handles: Vec<_> = (1..=4u32)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for round in 0..5 {
                        let mut txn = begin(&path).unwrap();
                        txn.find_task_mut(i).unwrap().title = format!("task {} round {}", i, round);
                        let id = txn.next_id;
                        txn.next_id += 1;
                        txn.tasks.push(sample_task(id, &format!("added by {} round {}", i, round)));
                        txn.commit().unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }

        let tf = load(&path).unwrap();
        assert_eq!(tf.tasks.len(), 4 + 4 * 5, "an added task was lost");
        let mut ids: Vec<u32> = tf.tasks.iter().map(|t| t.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), tf.tasks.len(), "duplicate ids were handed out");
        for i in 1..=4u32 {
            assert_eq!(tf.find_task(i).unwrap().title, format!("task {} round 4", i), "edit to task {} was lost", i);
        }
    }

    #[test]
    fn dropping_a_transaction_without_commit_changes_nothing() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let mut seed = TaskFile::new();
        seed.tasks = vec![sample_task(1, "keep")];
        save(&path, &seed).unwrap();
        let before = version(&path).unwrap();

        {
            let mut txn = begin(&path).unwrap();
            txn.tasks.clear();
        }

        assert_eq!(load(&path).unwrap().tasks.len(), 1);
        assert_eq!(version(&path).unwrap(), before);
    }

    #[test]
    fn every_commit_bumps_the_version() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        save(&path, &TaskFile::new()).unwrap();
        let v0 = version(&path).unwrap();
        begin(&path).unwrap().commit().unwrap();
        assert_eq!(version(&path).unwrap(), v0 + 1);
        save(&path, &TaskFile::new()).unwrap();
        assert_eq!(version(&path).unwrap(), v0 + 2);
        assert_eq!(load_versioned(&path).unwrap().1, v0 + 2);
    }

    #[test]
    fn projects_and_tags_persist_without_tasks_and_backfill_from_existing_tasks() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let mut seed = TaskFile::new();
        let mut t = sample_task(1, "a");
        t.project = Some("Work".to_string());
        seed.tasks = vec![t];
        save(&path, &seed).unwrap();
        assert_eq!(list_names(&path, Registry::Project).unwrap(), vec!["Work"]);
        assert_eq!(list_names(&path, Registry::Tag).unwrap(), vec!["alpha"]);

        assert_eq!(create_name(&path, Registry::Project, " Home ").unwrap(), "Home");
        assert_eq!(create_name(&path, Registry::Project, "home").unwrap(), "Home");
        assert!(create_name(&path, Registry::Tag, "a,b").is_err());
        assert!(create_name(&path, Registry::Tag, "  ").is_err());
        assert_eq!(list_names(&path, Registry::Project).unwrap(), vec!["Home", "Work"]);

        // Unused entries survive a task rewrite.
        begin(&path).unwrap().commit().unwrap();
        assert_eq!(list_names(&path, Registry::Project).unwrap(), vec!["Home", "Work"]);
    }

    #[test]
    fn deleting_a_project_or_tag_clears_it_from_tasks() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let mut seed = TaskFile::new();
        let mut t = sample_task(1, "a");
        t.project = Some("Work".to_string());
        t.tags = vec!["alpha".to_string(), "beta".to_string()];
        seed.tasks = vec![t, sample_task(2, "b")];
        save(&path, &seed).unwrap();
        let before = version(&path).unwrap();

        assert!(delete_name(&path, Registry::Project, "Work").unwrap());
        assert!(delete_name(&path, Registry::Tag, "alpha").unwrap());
        assert!(!delete_name(&path, Registry::Tag, "alpha").unwrap());

        let tf = load(&path).unwrap();
        assert_eq!(tf.find_task(1).unwrap().project, None);
        assert_eq!(tf.find_task(1).unwrap().tags, vec!["beta"]);
        assert!(tf.find_task(2).unwrap().tags.is_empty());
        assert!(list_names(&path, Registry::Project).unwrap().is_empty());
        assert_eq!(list_names(&path, Registry::Tag).unwrap(), vec!["beta"]);
        assert_eq!(version(&path).unwrap(), before + 2);
    }

    #[test]
    fn quadrant_delegate_follow_up_roundtrip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let mut t = sample_task(1, "Hand off");
        t.quadrant = Some(crate::task::Quadrant::UrgentImportant);
        t.delegate = Some("Dana".to_string());
        t.follow_up = Some(NaiveDate::from_ymd_opt(2026, 12, 25).unwrap());
        let mut tf = TaskFile::new();
        tf.tasks.push(t.clone());
        save(&path, &tf).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.tasks[0].quadrant, t.quadrant);
        assert_eq!(loaded.tasks[0].delegate, t.delegate);
        assert_eq!(loaded.tasks[0].follow_up, t.follow_up);
    }

    #[test]
    fn migration_adds_quadrant_delegate_follow_up_columns() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE tasks (id INTEGER PRIMARY KEY, title TEXT NOT NULL, status TEXT NOT NULL, priority TEXT NOT NULL,
                    tags TEXT NOT NULL DEFAULT '', created TEXT NOT NULL, updated TEXT, description TEXT, due_date TEXT,
                    project TEXT, recurrence TEXT, notes TEXT NOT NULL DEFAULT '', agent TEXT, effort TEXT);
                 INSERT INTO tasks (id, title, status, priority, tags, created) VALUES (1, 'Old', 'open', 'medium', '', '2026-01-01T00:00:00+00:00');",
            )
            .unwrap();
        }
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.tasks[0].quadrant, None);
        assert_eq!(loaded.tasks[0].delegate, None);
        assert_eq!(loaded.tasks[0].follow_up, None);
    }

    #[test]
    fn people_crud_is_case_insensitive() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let dana = create_person(&path, "Dana", Some("Designer; can take mockups")).unwrap();
        assert_eq!(dana.name, "Dana");
        assert!(create_person(&path, "dana", None).is_err());
        assert!(create_person(&path, "  ", None).is_err());
        let got = get_person(&path, "DANA").unwrap().unwrap();
        assert_eq!(got.name, "Dana");
        assert_eq!(got.description.as_deref(), Some("Designer; can take mockups"));
        create_person(&path, "alex", None).unwrap();
        let names: Vec<String> = list_people(&path).unwrap().into_iter().map(|p| p.name).collect();
        assert_eq!(names, vec!["alex", "Dana"]);
        let upd = update_person(&path, "dana", None, Some("")).unwrap().unwrap();
        assert_eq!(upd.description, None);
        assert!(update_person(&path, "nobody", None, None).unwrap().is_none());
        assert!(delete_person(&path, "ALEX").unwrap());
        assert!(!delete_person(&path, "alex").unwrap());
    }

    #[test]
    fn renaming_a_person_rewrites_delegate() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        create_person(&path, "Dana", None).unwrap();
        let mut t = sample_task(1, "Hand off");
        t.delegate = Some("Dana".to_string());
        let mut tf = TaskFile::new();
        tf.tasks.push(t);
        save(&path, &tf).unwrap();
        let p = update_person(&path, "Dana", Some("Danielle"), None).unwrap().unwrap();
        assert_eq!(p.name, "Danielle");
        assert_eq!(load(&path).unwrap().tasks[0].delegate.as_deref(), Some("Danielle"));
        create_person(&path, "Sam", None).unwrap();
        assert!(update_person(&path, "Sam", Some("danielle"), None).is_err());
    }

    #[test]
    fn deleting_a_person_with_open_delegated_task_is_refused_but_done_task_is_not() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        create_person(&path, "Dana", None).unwrap();
        let mut open = sample_task(1, "Open");
        open.delegate = Some("dana".to_string());
        let mut done = sample_task(2, "Done");
        done.status = Status::Done;
        done.delegate = Some("Dana".to_string());
        let mut tf = TaskFile::new();
        tf.tasks.push(open);
        tf.tasks.push(done);
        save(&path, &tf).unwrap();
        let err = delete_person(&path, "Dana").unwrap_err();
        assert!(err.contains("open delegated"), "{err}");
        let mut tf = load(&path).unwrap();
        tf.tasks[0].status = Status::Done;
        save(&path, &tf).unwrap();
        assert!(delete_person(&path, "Dana").unwrap());
    }

    fn sample_task(id: u32, title: &str) -> Task {
        Task {
            id,
            title: title.to_string(),
            status: Status::Open,
            priority: Priority::High,
            tags: vec!["alpha".to_string()],
            created: Utc::now(),
            updated: None,
            description: Some("Some description".to_string()),
            instructions: None,
            due_date: None,
            project: None,
            recurrence: None,
            notes: vec![],
            agent: None,
            effort: None,
            work_status: None, kind: Default::default(), paused: false, quadrant: None, delegate: None, follow_up: None, deadline: None,
        }
    }

    #[test]
    fn test_resolve_file_path_with_flag() {
        let p = resolve_file_path(Some("/tmp/my-tasks.db"));
        assert_eq!(p, PathBuf::from("/tmp/my-tasks.db"));
    }

    #[test]
    fn test_resolve_file_path_default() {
        unsafe { env::remove_var("TASK_FILE") };
        let p = resolve_file_path_inner(None, None);
        assert_eq!(p, PathBuf::from("tasks.db"));
    }

    #[test]
    fn test_resolve_file_path_config_default_dir() {
        let dir = tempdir().unwrap();
        let config_path = dir.path().join("config.md");
        std::fs::write(&config_path, "default-dir: /my/notes\n").unwrap();
        unsafe { env::remove_var("TASK_FILE") };
        let p = resolve_file_path_inner(None, Some(&config_path));
        assert_eq!(p, PathBuf::from("/my/notes/tasks.db"));
    }

    #[test]
    fn test_resolve_notes_dir_default_fallback() {
        let p = resolve_notes_dir_inner(&PathBuf::from("/my/tasks/tasks.db"), None);
        assert_eq!(p, PathBuf::from("/my/tasks/Notes"));
    }

    #[test]
    fn test_resolve_notes_dir_config_override() {
        let dir = tempdir().unwrap();
        let config_path = dir.path().join("config.md");
        std::fs::write(&config_path, "default-dir: /my/tasks\nnotes-dir: /my/notes\n").unwrap();
        let p = resolve_notes_dir_inner(&PathBuf::from("/my/tasks/tasks.db"), Some(&config_path));
        assert_eq!(p, PathBuf::from("/my/notes"));
    }

    #[test]
    fn test_resolve_notes_dir_config_without_notes_dir_key() {
        let dir = tempdir().unwrap();
        let config_path = dir.path().join("config.md");
        std::fs::write(&config_path, "default-dir: /my/tasks\n").unwrap();
        let p = resolve_notes_dir_inner(&PathBuf::from("/my/tasks/tasks.db"), Some(&config_path));
        assert_eq!(p, PathBuf::from("/my/tasks/Notes"));
    }

    #[test]
    fn test_load_nonexistent_creates_empty() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let tf = load(&path).unwrap();
        assert!(tf.tasks.is_empty());
        assert_eq!(tf.next_id, 1);
        assert!(path.exists());
    }

    #[test]
    fn test_save_and_load_roundtrip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let mut tf = TaskFile::new();
        tf.tasks.push(sample_task(1, "Test roundtrip"));
        tf.next_id = 2;
        save(&path, &tf).unwrap();

        let loaded = load(&path).unwrap();
        assert_eq!(loaded.tasks.len(), 1);
        assert_eq!(loaded.tasks[0].title, "Test roundtrip");
        assert_eq!(loaded.tasks[0].priority, Priority::High);
        assert_eq!(loaded.tasks[0].tags, vec!["alpha"]);
        assert_eq!(loaded.tasks[0].description, Some("Some description".to_string()));
        assert_eq!(loaded.next_id, 2);
    }

    #[test]
    fn test_save_overwrites_existing() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let mut tf = TaskFile::new();
        tf.tasks.push(sample_task(1, "Original"));
        save(&path, &tf).unwrap();

        let tf2 = TaskFile::new();
        save(&path, &tf2).unwrap();

        let loaded = load(&path).unwrap();
        assert_eq!(loaded.tasks.len(), 0);
    }

    #[test]
    fn test_roundtrip_preserves_all_optional_fields() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let mut tf = TaskFile::new();
        tf.tasks.push(Task {
            id: 7,
            title: "Full task".to_string(),
            status: Status::Done,
            priority: Priority::Critical,
            tags: vec!["a".to_string(), "b".to_string()],
            created: Utc::now(),
            updated: Some(Utc::now()),
            description: Some("desc".to_string()), instructions: None,
            due_date: NaiveDate::from_ymd_opt(2026, 12, 31),
            project: Some("My Project: v2".to_string()),
            recurrence: Some(Recurrence::from_str("weekly:fri").unwrap()),
            notes: vec!["note-a".to_string(), "note-b".to_string()],
            agent: Some("command-center".to_string()),
            effort: Some(Effort::Medium),
            work_status: Some(WorkStatus::InProgress), kind: Default::default(), paused: false, quadrant: None, delegate: None, follow_up: None, deadline: None,
        });
        save(&path, &tf).unwrap();

        let loaded = load(&path).unwrap();
        let t = &loaded.tasks[0];
        assert_eq!(t.status, Status::Done);
        assert_eq!(t.priority, Priority::Critical);
        assert_eq!(t.tags, vec!["a", "b"]);
        assert!(t.updated.is_some());
        assert_eq!(t.due_date, NaiveDate::from_ymd_opt(2026, 12, 31));
        assert_eq!(t.project, Some("My Project: v2".to_string()));
        assert_eq!(t.recurrence, Some(Recurrence::from_str("weekly:fri").unwrap()));
        assert_eq!(t.notes, vec!["note-a", "note-b"]);
        assert_eq!(t.agent, Some("command-center".to_string()));
        assert_eq!(t.effort, Some(Effort::Medium));
        assert_eq!(t.work_status, Some(WorkStatus::InProgress));
    }

    #[test]
    fn test_next_id_derived_from_max_existing_id() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let mut tf = TaskFile::new();
        tf.tasks.push(sample_task(5, "Five"));
        tf.tasks.push(sample_task(2, "Two"));
        save(&path, &tf).unwrap();

        let loaded = load(&path).unwrap();
        assert_eq!(loaded.next_id, 6);
    }

    #[test]
    fn test_load_migrates_existing_markdown() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("tasks.db");
        let md_path = dir.path().join("tasks.md");
        let content = "<!-- format:2 -->\n<!-- next-id:3 -->\n\n# Tasks\n\n## [ ] Task A\n<!-- id:1 priority:high tags:x,y created:2025-01-01T00:00:00+00:00 -->\n\nDescription here.\n\n## [x] Task B\n<!-- id:2 priority:low created:2025-01-02T00:00:00+00:00 updated:2025-01-03T00:00:00+00:00 -->\n";
        std::fs::write(&md_path, content).unwrap();

        let tf = load(&db_path).unwrap();
        assert_eq!(tf.tasks.len(), 2);
        assert_eq!(tf.next_id, 3);
        let task_a = tf.tasks.iter().find(|t| t.id == 1).unwrap();
        assert_eq!(task_a.title, "Task A");
        assert_eq!(task_a.priority, Priority::High);
        assert_eq!(task_a.tags, vec!["x", "y"]);
        assert_eq!(task_a.description, Some("Description here.".to_string()));

        // tasks.md is left untouched
        assert!(md_path.exists());
        assert_eq!(std::fs::read_to_string(&md_path).unwrap(), content);
    }

    #[test]
    fn test_load_no_markdown_no_db_creates_empty() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("tasks.db");
        let tf = load(&db_path).unwrap();
        assert!(tf.tasks.is_empty());
        assert!(db_path.exists());
    }

    #[test]
    fn test_load_does_not_remigrate_once_db_exists() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("tasks.db");
        let md_path = dir.path().join("tasks.md");
        std::fs::write(&md_path, "<!-- format:2 -->\n<!-- next-id:2 -->\n\n# Tasks\n\n## [ ] From markdown\n<!-- id:1 priority:medium created:2025-01-01T00:00:00+00:00 -->\n").unwrap();

        // First load migrates.
        load(&db_path).unwrap();

        // Now save an empty TaskFile directly to the DB (simulating the user deleting the task).
        save(&db_path, &TaskFile::new()).unwrap();

        // A second load must NOT re-migrate from tasks.md (which still has the old task).
        let tf = load(&db_path).unwrap();
        assert!(tf.tasks.is_empty());
    }

    #[test]
    fn test_migration_transaction_atomicity_on_insert_failure() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("tasks.db");
        let md_path = dir.path().join("tasks.md");
        // Create a markdown file with two tasks sharing the same ID (will cause constraint violation on second insert)
        let content = "<!-- format:2 -->\n<!-- next-id:3 -->\n\n# Tasks\n\n## [ ] Task 1\n<!-- id:1 priority:high created:2025-01-01T00:00:00+00:00 -->\n\n## [ ] Task 2\n<!-- id:1 priority:medium created:2025-01-02T00:00:00+00:00 -->\n";
        std::fs::write(&md_path, content).unwrap();

        // Migration should fail due to duplicate ID
        let result = load(&db_path);
        assert!(result.is_err(), "Expected migration to fail due to duplicate task ID");

        // The database file exists (created by open_conn), but should be empty (transaction rolled back)
        assert!(db_path.exists());
        let tf = load(&db_path).unwrap();
        assert!(tf.tasks.is_empty(), "Database should be empty after failed migration");
    }

    #[test]
    fn test_backup_daily_creates_backup_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let mut tf = TaskFile::new();
        tf.tasks.push(sample_task(1, "Backed up"));
        save(&path, &tf).unwrap();

        backup_daily(&path);

        let backup_dir = dir.path().join(".backups");
        assert!(backup_dir.exists());
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let backup_path = backup_dir.join(format!("tasks-{}.db", today));
        assert!(backup_path.exists());

        let backed_up = load(&backup_path).unwrap();
        assert_eq!(backed_up.tasks.len(), 1);
        assert_eq!(backed_up.tasks[0].title, "Backed up");
    }

    #[test]
    fn test_backup_daily_no_file_no_error() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nonexistent.db");
        backup_daily(&path); // should not panic
        assert!(!dir.path().join(".backups").exists());
    }

    #[test]
    fn test_backup_daily_overwrites_same_day() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let mut tf = TaskFile::new();
        tf.tasks.push(sample_task(1, "Version 1"));
        save(&path, &tf).unwrap();
        backup_daily(&path);

        let mut tf2 = TaskFile::new();
        tf2.tasks.push(sample_task(1, "Version 2"));
        save(&path, &tf2).unwrap();
        backup_daily(&path);

        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let backup_path = dir.path().join(".backups").join(format!("tasks-{}.db", today));
        let backed_up = load(&backup_path).unwrap();
        assert_eq!(backed_up.tasks[0].title, "Version 2");
    }

    #[test]
    fn test_backup_daily_prunes_old_files() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        save(&path, &TaskFile::new()).unwrap();
        let backup_dir = dir.path().join(".backups");
        fs::create_dir(&backup_dir).unwrap();
        for i in 1..=9 {
            fs::write(backup_dir.join(format!("tasks-2025-01-{:02}.db", i)), "old").unwrap();
        }
        backup_daily(&path);
        let entries: Vec<_> = fs::read_dir(&backup_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("tasks-"))
            .collect();
        assert_eq!(entries.len(), 7);
        assert!(!backup_dir.join("tasks-2025-01-01.db").exists());
        assert!(!backup_dir.join("tasks-2025-01-02.db").exists());
        assert!(!backup_dir.join("tasks-2025-01-03.db").exists());
        assert!(backup_dir.join("tasks-2025-01-04.db").exists());
    }

    #[test]
    fn test_migration_adds_work_status_column_to_pre_existing_db() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");

        // Simulate a real pre-existing database: create it with the schema
        // as it existed before this change (no work_status column), and
        // seed one row, using raw SQL rather than going through db::save
        // (which would already include the new column).
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE tasks (
                    id          INTEGER PRIMARY KEY,
                    title       TEXT NOT NULL,
                    status      TEXT NOT NULL,
                    priority    TEXT NOT NULL,
                    tags        TEXT NOT NULL DEFAULT '',
                    created     TEXT NOT NULL,
                    updated     TEXT,
                    description TEXT,
                    due_date    TEXT,
                    project     TEXT,
                    recurrence  TEXT,
                    notes       TEXT NOT NULL DEFAULT '',
                    agent       TEXT,
                    effort      TEXT
                );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tasks (id, title, status, priority, tags, created) VALUES (1, 'Pre-existing', 'open', 'medium', '', '2026-01-01T00:00:00+00:00')",
                [],
            )
            .unwrap();
        }

        // Opening it now (via the normal load path) must not error, must
        // not lose the existing row, and the new column must be usable.
        let task_file = load(&path).unwrap();
        assert_eq!(task_file.tasks.len(), 1);
        assert_eq!(task_file.tasks[0].title, "Pre-existing");
        assert_eq!(task_file.tasks[0].work_status, None);

        // And a subsequent save/load round-trip with work_status set works.
        let mut task_file = task_file;
        task_file.tasks[0].work_status = Some(WorkStatus::InProgress);
        save(&path, &task_file).unwrap();
        let reloaded = load(&path).unwrap();
        assert_eq!(reloaded.tasks[0].work_status, Some(WorkStatus::InProgress));
        // instructions column was added by the same migration path.
        assert_eq!(reloaded.tasks[0].instructions, None);
        let mut reloaded = reloaded;
        reloaded.tasks[0].instructions = Some("do it".to_string());
        save(&path, &reloaded).unwrap();
        assert_eq!(load(&path).unwrap().tasks[0].instructions.as_deref(), Some("do it"));
    }

    #[test]
    fn deadline_column_is_added_to_an_old_database() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE tasks (
                    id INTEGER PRIMARY KEY, title TEXT NOT NULL, status TEXT NOT NULL, priority TEXT NOT NULL,
                    tags TEXT NOT NULL DEFAULT '', created TEXT NOT NULL, updated TEXT, description TEXT,
                    due_date TEXT, project TEXT, recurrence TEXT, notes TEXT NOT NULL DEFAULT '', agent TEXT, effort TEXT
                );
                INSERT INTO tasks (id, title, status, priority, tags, created) VALUES (1, 'Old', 'open', 'medium', '', '2026-01-01T00:00:00+00:00');",
            )
            .unwrap();
        }
        let mut tf = load(&path).unwrap();
        assert_eq!(tf.tasks[0].deadline, None);
        tf.tasks[0].deadline = NaiveDate::from_ymd_opt(2027, 5, 6);
        save(&path, &tf).unwrap();
        assert_eq!(load(&path).unwrap().tasks[0].deadline, NaiveDate::from_ymd_opt(2027, 5, 6));
    }

    fn patch(f: impl FnOnce(&mut ProjectPatch)) -> ProjectPatch {
        let mut p = ProjectPatch::default();
        f(&mut p);
        p
    }

    #[test]
    fn project_migration_adds_columns_to_old_schema() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE projects (name TEXT PRIMARY KEY COLLATE NOCASE); INSERT INTO projects (name) VALUES ('Old');").unwrap();
        }
        let projects = list_projects(&path, true).unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].name, "Old");
        assert_eq!(projects[0].status, ProjectStatus::Active);
        assert_eq!(projects[0].description, None);
        // Opening again must not fail on the already-added columns.
        assert_eq!(list_projects(&path, true).unwrap().len(), 1);
    }

    #[test]
    fn create_and_update_project_metadata() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let p = create_project(&path, &patch(|p| {
            p.name = Some("Home Lab".into());
            p.description = Some("Rack".into());
            p.color = Some("Teal".into());
            p.due = Some("2027-01-31".into());
            p.default_agent = Some("Home".into());
        })).unwrap();
        assert_eq!(p.color.as_deref(), Some("teal"));
        assert!(p.created.is_some());

        let before = version(&path).unwrap();
        let u = update_project(&path, "home lab", &patch(|p| {
            p.status = Some("on-hold".into());
            p.description = Some("".into());
        })).unwrap().unwrap();
        assert_eq!(u.name, "Home Lab");
        assert_eq!(u.status, ProjectStatus::OnHold);
        assert_eq!(u.description, None);
        assert_eq!(u.color.as_deref(), Some("teal"));
        assert!(version(&path).unwrap() > before);

        assert!(update_project(&path, "Nope", &patch(|p| p.status = Some("done".into()))).unwrap().is_none());
    }

    #[test]
    fn project_validation_rejects_bad_values() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        create_project(&path, &patch(|p| p.name = Some("P".into()))).unwrap();
        for bad in [
            patch(|p| p.status = Some("paused".into())),
            patch(|p| p.color = Some("#12".into())),
            patch(|p| p.color = Some("mauve".into())),
            patch(|p| p.due = Some("tomorrow".into())),
            patch(|p| p.name = Some("  ".into())),
        ] {
            assert!(update_project(&path, "P", &bad).is_err());
        }
        assert!(create_project(&path, &patch(|p| p.color = Some("nope".into()))).is_err());
        assert_eq!(get_project(&path, "P").unwrap().unwrap().status, ProjectStatus::Active);
    }

    #[test]
    fn archived_projects_hidden_unless_all() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        create_project(&path, &patch(|p| p.name = Some("A".into()))).unwrap();
        create_project(&path, &patch(|p| { p.name = Some("B".into()); p.status = Some("archived".into()); })).unwrap();
        let names = |all| list_projects(&path, all).unwrap().into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(names(false), vec!["A"]);
        assert_eq!(names(true), vec!["A", "B"]);
    }

    #[test]
    fn rename_project_cascades_to_tasks_and_rejects_collisions() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let mut tf = TaskFile::new();
        let mut t1 = sample_task(1, "one");
        t1.project = Some("Old".into());
        let mut t2 = sample_task(2, "two");
        t2.project = Some("Other".into());
        tf.tasks = vec![t1, t2];
        tf.next_id = 3;
        save(&path, &tf).unwrap();

        let renamed = update_project(&path, "Old", &patch(|p| p.name = Some("New".into()))).unwrap().unwrap();
        assert_eq!(renamed.name, "New");
        let tf = load(&path).unwrap();
        assert_eq!(tf.find_task(1).unwrap().project.as_deref(), Some("New"));
        assert_eq!(tf.find_task(2).unwrap().project.as_deref(), Some("Other"));
        assert!(get_project(&path, "Old").unwrap().is_none());

        let err = update_project(&path, "New", &patch(|p| p.name = Some("other".into()))).unwrap_err();
        assert!(err.contains("already exists"), "{}", err);
        assert_eq!(load(&path).unwrap().find_task(1).unwrap().project.as_deref(), Some("New"));

        // Case-only rename is allowed.
        update_project(&path, "New", &patch(|p| p.name = Some("NEW".into()))).unwrap().unwrap();
        assert_eq!(load(&path).unwrap().find_task(1).unwrap().project.as_deref(), Some("NEW"));
    }
}
