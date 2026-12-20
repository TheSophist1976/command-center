use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "task", about = "A fast CLI task manager with an interactive TUI", version)]
pub struct Cli {
    /// Path to the task file (default: tasks.md)
    #[arg(long, global = true)]
    pub file: Option<String>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Launch interactive terminal UI
    Tui,
    /// Run the web UI server (foreground, http://127.0.0.1:4287)
    Serve,
    /// Configure task directories and install AGENTS.md and Claude skills
    Setup,
    /// Update task to the latest release
    Update {
        /// Only report whether an update is available
        #[arg(long)]
        check: bool,
    },
    /// Re-install AGENTS.md and Claude skills from this binary (used by `task update`)
    #[command(hide = true)]
    RefreshFiles {
        /// Leave user-edited files alone instead of asking
        #[arg(long)]
        skip_edited: bool,
    },

    /// Authenticate with external services
    Auth {
        #[command(subcommand)]
        subcommand: AuthCommand,
    },

    /// Manage application configuration
    Config {
        #[command(subcommand)]
        subcommand: ConfigCommand,
    },

    /// Manage the remote MCP endpoint (passphrase, status, revoke, setup)
    Mcp {
        #[command(subcommand)]
        command: McpCommand,
    },

    /// Manage notes
    Note {
        #[command(subcommand)]
        subcommand: NoteCommand,
    },

    /// Manage the people tasks can be delegated to
    People {
        #[command(subcommand)]
        subcommand: PeopleCommand,
    },

    /// Manage projects and their metadata
    Project {
        #[command(subcommand)]
        subcommand: ProjectCommand,
    },

    /// Manage agent profiles and instructions
    Agent {
        #[command(subcommand)]
        subcommand: AgentCommand,
    },

    /// Show which agent profile is in effect (TASK_AGENT, else the working directory)
    Whoami {
        /// Print JSON instead of text
        #[arg(long)]
        json: bool,
    },

    /// List the tasks an agent should work now, in order
    Next {
        /// Agent profile (default: TASK_AGENT, else the profile for the working directory)
        #[arg(long)]
        agent: Option<String>,

        /// Return at most this many tasks
        #[arg(long)]
        limit: Option<usize>,

        /// Print the full work queue as JSON: instructions, memory, tasks, review threads, notes
        #[arg(long)]
        json: bool,
    },

    /// Add a new task
    Add {
        /// Task title (wrap in quotes if it contains spaces)
        title: String,

        /// Priority: critical, high, medium (default), low
        #[arg(short, long, default_value = "medium")]
        priority: String,

        /// Due date: YYYY-MM-DD or weekday name (e.g. monday, fri)
        #[arg(short, long)]
        due: Option<String>,

        /// Project name
        #[arg(long)]
        project: Option<String>,

        /// Comma-separated tags (e.g. security,ci-cd)
        #[arg(long)]
        tags: Option<String>,

        /// Agent to assign the task to
        #[arg(long)]
        agent: Option<String>,

        /// Task description
        #[arg(long)]
        description: Option<String>,

        /// Task instructions (what an agent or person should do), separate from the description
        #[arg(long)]
        instructions: Option<String>,

        /// Eisenhower quadrant: urgent-important, important, urgent, neither
        #[arg(long)]
        quadrant: Option<String>,

        /// Delegate the task to a person from `task people` (instead of an agent)
        #[arg(long)]
        delegate: Option<String>,

        /// When to follow up with the delegate (YYYY-MM-DD or a weekday)
        #[arg(long)]
        follow_up: Option<String>,
    },

    /// List tasks
    List {
        /// Filter by status: open or done
        #[arg(long)]
        status: Option<String>,

        /// Filter by assigned agent, ignoring case (default: TASK_AGENT when set)
        #[arg(long)]
        agent: Option<String>,

        /// Filter by project
        #[arg(long)]
        project: Option<String>,

        /// Filter by a single tag
        #[arg(long)]
        tag: Option<String>,

        /// Only show tasks due on or before this date (YYYY-MM-DD)
        #[arg(long)]
        due_before: Option<String>,

        /// Filter by the person a task is delegated to, ignoring case
        #[arg(long)]
        delegate: Option<String>,

        /// List services instead of tasks (services are hidden otherwise)
        #[arg(long)]
        services: bool,
    },

    /// Show a task's full detail
    Show {
        /// Task id
        id: u32,
    },

    /// Edit a task
    Edit {
        /// Task id
        id: u32,

        #[arg(long)]
        title: Option<String>,

        #[arg(short, long)]
        priority: Option<String>,

        #[arg(short, long)]
        due: Option<String>,

        #[arg(long)]
        project: Option<String>,

        #[arg(long)]
        tags: Option<String>,

        #[arg(long)]
        agent: Option<String>,

        #[arg(long)]
        description: Option<String>,

        #[arg(long)]
        instructions: Option<String>,

        #[arg(long)]
        effort: Option<String>,

        #[arg(long)]
        work_status: Option<String>,

        #[arg(long)]
        recur: Option<String>,

        /// Turn the task into a service (needs a recurrence and a due date)
        #[arg(long, conflicts_with = "no_service")]
        service: bool,

        /// Turn a service back into a normal task
        #[arg(long)]
        no_service: bool,

        /// Eisenhower quadrant: urgent-important, important, urgent, neither ("" clears)
        #[arg(long)]
        quadrant: Option<String>,

        /// Delegate to a person from `task people` ("" takes the task back)
        #[arg(long)]
        delegate: Option<String>,

        /// When to follow up with the delegate (YYYY-MM-DD or a weekday; "" clears)
        #[arg(long)]
        follow_up: Option<String>,

        /// Skip the state transition rules (human only; never sets agent-only states)
        #[arg(long)]
        force: bool,
    },

    /// Talk with the human on a task: read the conversation, reply, ask a question
    Thread {
        #[command(subcommand)]
        subcommand: ThreadCommand,
    },

    /// Manage services: recurring agent jobs that advance their own schedule
    Service {
        #[command(subcommand)]
        subcommand: ServiceCommand,
    },

    /// Mark a task done
    Done {
        /// Task id
        id: u32,
    },

    /// Reopen a completed task
    Reopen {
        /// Task id
        id: u32,

        /// Reset the task to todo even if it is not done (human only)
        #[arg(long)]
        force: bool,
    },

    /// Delete a task
    Rm {
        /// Task id
        id: u32,
    },
}

#[derive(Subcommand)]
pub enum ThreadCommand {
    /// Show a task's conversation
    Show {
        /// Task id
        id: u32,
    },

    /// Post to a task's conversation (give exactly one of --reply or --question)
    Post {
        /// Task id
        id: u32,

        /// Reply to the human (does not change the task's work status)
        #[arg(long, allow_hyphen_values = true, conflicts_with = "question")]
        reply: Option<String>,

        /// Ask the human a blocking question and set the task to needs-input
        #[arg(long, allow_hyphen_values = true)]
        question: Option<String>,
    },

    /// Merge old review-thread and question notes into each task's thread
    Migrate {
        /// Report what would change without writing anything
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
pub enum ServiceCommand {
    /// Add a service
    Add {
        /// Service title
        title: String,

        /// Recurrence pattern (required)
        #[arg(long)]
        recur: String,

        /// First run date (YYYY-MM-DD or weekday; default: today)
        #[arg(short, long)]
        due: Option<String>,

        /// Agent that runs the service
        #[arg(long)]
        agent: Option<String>,

        #[arg(short, long, default_value = "medium")]
        priority: String,

        #[arg(long)]
        project: Option<String>,

        #[arg(long)]
        tags: Option<String>,

        #[arg(long)]
        description: Option<String>,

        /// What the agent should do on each run
        #[arg(long)]
        instructions: Option<String>,
    },

    /// List services
    List,

    /// Show a service with its last run
    Show {
        id: u32,
    },

    /// Record a run and advance the service to its next scheduled date
    Run {
        id: u32,

        /// ok or failed
        #[arg(long)]
        result: String,

        /// What the run did, or why it failed
        #[arg(long)]
        summary: Option<String>,

        /// Print the run and the next due date as JSON
        #[arg(long)]
        json: bool,
    },

    /// Pause a service (task next stops listing it)
    Pause {
        id: u32,
    },

    /// Resume a paused service
    Resume {
        id: u32,
    },

    /// Show a service's run history, newest first
    Runs {
        id: u32,

        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

#[derive(Subcommand)]
pub enum AgentCommand {
    /// Manage agent instruction notes
    Instructions {
        /// Agent name (must match an agent-<name> profile in config)
        name: String,

        #[command(subcommand)]
        action: AgentInstructionsCommand,
    },

    /// Manage agent memory notes
    Memory {
        /// Agent name (must match an agent-<name> profile in config)
        name: String,

        #[command(subcommand)]
        action: AgentMemoryCommand,
    },
}

#[derive(Subcommand)]
pub enum AgentMemoryCommand {
    /// Show the agent's memory note
    Show,

    /// Create or update the agent's memory note
    Edit {
        /// New title for the memory note
        #[arg(long)]
        title: Option<String>,

        /// New body (replaces entire body)
        #[arg(long, allow_hyphen_values = true)]
        body:Option<String>,
    },
}

#[derive(Subcommand)]
pub enum AgentInstructionsCommand {
    /// Show the agent's instruction note
    Show,

    /// Create or update the agent's instruction note
    Edit {
        /// New title for the instruction note
        #[arg(long)]
        title: Option<String>,

        /// New body (replaces entire body)
        #[arg(long, allow_hyphen_values = true)]
        body:Option<String>,
    },
}

#[derive(Subcommand)]
pub enum AuthCommand {
    /// Authenticate with Todoist using a personal API token
    Todoist {
        /// Personal API token (skips interactive prompt)
        #[arg(long)]
        token: Option<String>,
    },

    /// Show authentication status
    Status,

    /// Revoke stored authentication tokens
    Revoke,
}

#[derive(Subcommand)]
pub enum ConfigCommand {
    /// Set a configuration value
    Set {
        /// Configuration key (e.g., default-dir)
        key: String,

        /// Configuration value
        value: String,
    },

    /// Get a configuration value
    Get {
        /// Configuration key (e.g., default-dir)
        key: String,
    },
}

#[derive(Subcommand)]
pub enum McpCommand {
    /// Set the passphrase used to approve remote MCP connections
    SetPassphrase {
        /// Passphrase (prompted twice without echo when omitted)
        passphrase: Option<String>,
    },

    /// Show remote MCP configuration and token counts
    Status,

    /// Revoke all clients and tokens (the passphrase is kept)
    Revoke,

    /// Print the Tailscale Funnel commands and connector URL
    Setup,
}

#[derive(Subcommand)]
pub enum NoteCommand {
    /// List all notes
    List,

    /// Create a new note
    Add {
        /// Note title
        title: String,

        /// Link note to this task ID
        #[arg(long)]
        task: Option<u32>,
    },

    /// Show a note's content
    Show {
        /// Note slug
        slug: String,
    },

    /// Edit a note's title or body
    Edit {
        /// Note slug
        slug: String,

        /// New title
        #[arg(long)]
        title: Option<String>,

        /// New body (replaces entire body)
        #[arg(long, allow_hyphen_values = true)]
        body:Option<String>,
    },

    /// Delete a note
    Rm {
        /// Note slug
        slug: String,
    },

    /// Append a section to a note's existing body
    Append {
        /// Note slug
        slug: String,

        /// Markdown text to append (including its own header, if any)
        #[arg(long, allow_hyphen_values = true)]
        body:String,
    },

    /// Link a note to a task
    Link {
        /// Note slug
        slug: String,

        /// Task ID to link to
        task_id: u32,
    },

    /// Unlink the note from a task
    Unlink {
        /// Task ID to unlink
        task_id: u32,
    },
}

#[derive(Subcommand)]
pub enum PeopleCommand {
    /// List people and what can be delegated to them
    List {
        /// Print people as JSON
        #[arg(long)]
        json: bool,
    },

    /// Add a person
    Add {
        name: String,

        /// Who they are and what can be delegated to them (agents read this)
        #[arg(long)]
        description: Option<String>,
    },

    /// Rename a person or change their description ("" clears it)
    Edit {
        name: String,

        #[arg(long)]
        rename: Option<String>,

        #[arg(long)]
        description: Option<String>,
    },

    /// Remove a person (refused while open tasks are delegated to them)
    Rm {
        name: String,
    },
}

#[derive(Subcommand)]
pub enum ProjectCommand {
    /// List projects (archived ones only with --all)
    List {
        /// Include archived projects
        #[arg(long)]
        all: bool,

        /// Print projects as JSON
        #[arg(long)]
        json: bool,
    },

    /// Show one project
    Show {
        name: String,

        /// Print the project as JSON
        #[arg(long)]
        json: bool,
    },

    /// Add a project
    Add {
        name: String,

        #[arg(long)]
        description: Option<String>,

        /// active (default), on-hold, done, archived
        #[arg(long)]
        status: Option<String>,

        /// Named color (red, orange, yellow, green, teal, blue, purple, pink, gray) or #rrggbb
        #[arg(long)]
        color: Option<String>,

        /// Agent that new tasks in this project are assigned to by default
        #[arg(long)]
        agent: Option<String>,

        /// Project deadline (YYYY-MM-DD)
        #[arg(long)]
        due: Option<String>,
    },

    /// Edit a project; an empty value clears a field
    Edit {
        name: String,

        #[arg(long)]
        description: Option<String>,

        #[arg(long)]
        status: Option<String>,

        #[arg(long)]
        color: Option<String>,

        #[arg(long)]
        agent: Option<String>,

        #[arg(long)]
        due: Option<String>,

        /// Rename the project, updating every task that uses it
        #[arg(long)]
        rename: Option<String>,
    },

    /// Delete a project and clear it from every task that uses it
    Delete {
        name: String,
    },
}
