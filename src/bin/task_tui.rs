use std::process;

use clap::Parser;

use task::cli::{AgentCommand, AgentInstructionsCommand, AgentMemoryCommand, AuthCommand, Cli, Command, ConfigCommand, NoteCommand, ThreadCommand};

fn main() {
    let cli = Cli::parse();

    let code = match run(cli) {
        Ok(()) => 0,
        Err((code, msg)) => {
            eprintln!("Error: {}", msg);
            code
        }
    };
    process::exit(code);
}

fn run(cli: Cli) -> Result<(), (i32, String)> {
    let path = task::db::resolve_file_path(cli.file.as_deref());
    task::db::backup_daily(&path);

    match cli.command {
        None | Some(Command::Tui) => {
            task::tui::run(&path).map_err(|e| (1, e))?;
            Ok(())
        }

        Some(Command::Auth { subcommand }) => match subcommand {
            AuthCommand::Todoist { token } => {
                let token = task::auth::prompt_for_token(token).map_err(|e| (1, e))?;
                task::auth::write_token(&token).map_err(|e| (1, e))?;
                println!("Todoist token stored.");
                Ok(())
            }

            AuthCommand::Status => {
                let todoist_status = if task::auth::read_token().is_some() {
                    "Todoist token: present"
                } else {
                    "Todoist token: not set"
                };
                println!("{}", todoist_status);
                Ok(())
            }

            AuthCommand::Revoke => {
                let todoist_deleted = task::auth::delete_token().map_err(|e| (1, e))?;
                let mut msgs = Vec::new();
                if todoist_deleted { msgs.push("Todoist token revoked."); }
                if msgs.is_empty() { msgs.push("No tokens found."); }
                println!("{}", msgs.join(" "));
                Ok(())
            }
        },

        Some(Command::Config { subcommand }) => match subcommand {
            ConfigCommand::Set { key, value } => {
                task::config::write_config_value(&key, &value).map_err(|e| (1, e))?;
                println!("Set {} = {}", key, value);
                Ok(())
            }
            ConfigCommand::Get { key } => {
                match task::config::read_config_value(&key) {
                    Some(val) => println!("{}", val),
                    None => println!("{} is not set", key),
                }
                Ok(())
            }
        },

        Some(Command::Thread { subcommand }) => {
            let dir = task::db::resolve_notes_dir(&path);
            let out = match subcommand {
                ThreadCommand::Show { id } => task::commands::thread_show(&dir, id)?,
                ThreadCommand::Post { id, reply, question } => {
                    task::commands::thread_post(&path, &dir, id, reply, question, task::commands::cli_actor())?
                }
                ThreadCommand::Migrate { dry_run } => task::commands::thread_migrate(&path, &dir, dry_run)?,
            };
            println!("{}", out);
            Ok(())
        }

        Some(Command::Note { subcommand }) => {
            let dir = task::db::resolve_notes_dir(&path);
            let task_filename = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("tasks.md")
                .to_string();
            match subcommand {
                NoteCommand::List => {
                    let notes = task::note::discover_notes(&dir, &task_filename);
                    for n in &notes {
                        println!("{}  {}", n.slug, n.title);
                    }
                    Ok(())
                }

                NoteCommand::Add { title, task: task_id } => {
                    let base_slug = task::note::slugify(&title);
                    let slug = task::note::unique_slug(&dir, &base_slug);
                    let new_note = task::note::Note {
                        slug: slug.clone(),
                        title: title.clone(),
                        body: String::new(),
                    };
                    let file_path = task::note::write_note(&dir, &new_note).map_err(|e| (1, e))?;
                    println!("{}", file_path.display());

                    if let Some(id) = task_id {
                        let mut task_file = task::db::begin(&path).map_err(|e| (1, e))?;
                        match task_file.find_task_mut(id) {
                            Some(t) => {
                                if !t.notes.contains(&slug) {
                                    t.notes.push(slug.clone());
                                }
                                task_file.commit().map_err(|e| (1, e))?;
                            }
                            None => {
                                eprintln!("Warning: task {} not found; note was created but not linked", id);
                                return Err((1, format!("task {} not found", id)));
                            }
                        }
                    }
                    Ok(())
                }

                NoteCommand::Show { slug } => {
                    if let Some(l) = task::thread::legacy_of(&slug) {
                        let id = match l { task::thread::Legacy::Review(i) | task::thread::Legacy::Question(i) => i };
                        if let Some(v) = task::thread::view(&dir, id) {
                            println!("# Conversation\n\n{}", v.body);
                            return Ok(());
                        }
                    }
                    let note_path = dir.join(format!("{}.md", slug));
                    let n = task::note::read_note(&note_path).map_err(|e| (1, e))?;
                    println!("# {}", n.title);
                    if !n.body.is_empty() {
                        println!();
                        print!("{}", n.body);
                        if !n.body.ends_with('\n') {
                            println!();
                        }
                    }
                    Ok(())
                }

                NoteCommand::Edit { slug, title, body } => {
                    if title.is_none() && body.is_none() {
                        return Err((1, "at least one of --title or --body must be provided".to_string()));
                    }
                    if let (Some(l), Some(b)) = (task::thread::legacy_of(&slug), body.as_deref()) {
                        // Old callers replaced the whole note; the thread only ever grows.
                        let out = task::commands::legacy_note_write(&path, &dir, l, b)?;
                        println!("{}", out);
                        return Ok(());
                    }
                    let note_path = dir.join(format!("{}.md", slug));
                    let mut n = task::note::read_note(&note_path).map_err(|e| (1, e))?;
                    if let Some(t) = title {
                        n.title = t;
                    }
                    if let Some(b) = body {
                        n.body = b;
                    }
                    let file_path = task::note::write_note(&dir, &n).map_err(|e| (1, e))?;
                    println!("{}", file_path.display());
                    Ok(())
                }

                NoteCommand::Rm { slug } => {
                    task::note::delete_note(&dir, &slug).map_err(|e| (1, e))?;
                    println!("Deleted note: {}", slug);
                    Ok(())
                }

                NoteCommand::Append { slug, body } => {
                    if let Some(l) = task::thread::legacy_of(&slug) {
                        let out = task::commands::legacy_note_write(&path, &dir, l, &body)?;
                        println!("{}", out);
                        return Ok(());
                    }
                    let file_path = task::note::append_to_note(&dir, &slug, &body).map_err(|e| (1, e))?;
                    println!("{}", file_path.display());
                    Ok(())
                }

                NoteCommand::Link { slug, task_id } => {
                    let mut task_file = task::db::begin(&path).map_err(|e| (1, e))?;
                    match task_file.find_task_mut(task_id) {
                        Some(t) => {
                            if !t.notes.contains(&slug) {
                                t.notes.push(slug.clone());
                                task_file.commit().map_err(|e| (1, e))?;
                                println!("Linked note '{}' to task {}", slug, task_id);
                            } else {
                                println!("Note '{}' already linked to task {}", slug, task_id);
                            }
                            Ok(())
                        }
                        None => Err((1, format!("task {} not found", task_id))),
                    }
                }

                NoteCommand::Unlink { task_id } => {
                    let mut task_file = task::db::begin(&path).map_err(|e| (1, e))?;
                    match task_file.find_task_mut(task_id) {
                        Some(t) => {
                            if t.notes.is_empty() {
                                println!("Task {} has no linked notes", task_id);
                            } else if t.notes.len() == 1 {
                                let removed = t.notes.remove(0);
                                task_file.commit().map_err(|e| (1, e))?;
                                println!("Unlinked note '{}' from task {}", removed, task_id);
                            } else {
                                println!("Task {} has {} notes. Use `task note link` to manage.", task_id, t.notes.len());
                            }
                            Ok(())
                        }
                        None => Err((1, format!("task {} not found", task_id))),
                    }
                }
            }
        }

        Some(Command::People { subcommand }) => {
            println!("{}", task::commands::people(&path, subcommand)?);
            Ok(())
        }

        Some(Command::Project { subcommand }) => {
            println!("{}", task::commands::project(&path, subcommand)?);
            Ok(())
        }

        Some(Command::Mcp { command }) => task::mcp::cli::run(command).map_err(|e| (1, e)),

        Some(Command::Agent { subcommand }) => {
            let notes_dir = task::db::resolve_notes_dir(&path);

            match subcommand {
                AgentCommand::Instructions { name, action } => {
                    let slug = task::config::read_config_value(
                        &format!("agent-{}-instructions", name)
                    )
                    .unwrap_or_else(|| task::note::slugify(&name));

                    let agents_dir = notes_dir.join("Agents").join(&slug);
                    let note_path = agents_dir.join("instructions.md");
                    let legacy_path = notes_dir.join("Instructions").join(format!("{}.md", slug));

                    match action {
                        AgentInstructionsCommand::Show => {
                            let read_path = if note_path.exists() {
                                &note_path
                            } else if legacy_path.exists() {
                                &legacy_path
                            } else {
                                println!("No instructions found for agent '{}'.", name);
                                return Ok(());
                            };
                            match task::note::read_note(read_path) {
                                Ok(note) => {
                                    println!("# {}\n\n{}", note.title, note.body);
                                    Ok(())
                                }
                                Err(e) => Err((1, e)),
                            }
                        }

                        AgentInstructionsCommand::Edit { title, body } => {
                            if title.is_none() && body.is_none() {
                                return Err((1, "Provide at least --title or --body.".to_string()));
                            }
                            let read_path = if note_path.exists() { &note_path } else if legacy_path.exists() { &legacy_path } else { &note_path };
                            let existing = if read_path.exists() {
                                task::note::read_note(read_path).ok()
                            } else {
                                None
                            };
                            let new_title = title
                                .unwrap_or_else(|| existing.as_ref().map(|n| n.title.clone()).unwrap_or_else(|| format!("{} Instructions", name)));
                            let new_body = body
                                .unwrap_or_else(|| existing.as_ref().map(|n| n.body.clone()).unwrap_or_default());
                            let note = task::note::Note {
                                slug: "instructions".to_string(),
                                title: new_title,
                                body: new_body,
                            };
                            task::note::write_note(&agents_dir, &note)
                                .map(|p| println!("{}", p.display()))
                                .map_err(|e| (1, e))
                        }
                    }
                }

                AgentCommand::Memory { name, action } => {
                    let slug = task::note::slugify(&name);
                    let agents_dir = notes_dir.join("Agents").join(&slug);
                    let memory_path = agents_dir.join("memory.md");

                    match action {
                        AgentMemoryCommand::Show => {
                            if memory_path.exists() {
                                match task::note::read_note(&memory_path) {
                                    Ok(note) => {
                                        println!("# {}\n\n{}", note.title, note.body);
                                        Ok(())
                                    }
                                    Err(e) => Err((1, e)),
                                }
                            } else {
                                println!("No memory found for agent '{}'.", name);
                                Ok(())
                            }
                        }

                        AgentMemoryCommand::Edit { title, body } => {
                            if title.is_none() && body.is_none() {
                                return Err((1, "Provide at least --title or --body.".to_string()));
                            }
                            let existing = if memory_path.exists() {
                                task::note::read_note(&memory_path).ok()
                            } else {
                                None
                            };
                            let new_title = title
                                .unwrap_or_else(|| existing.as_ref().map(|n| n.title.clone()).unwrap_or_else(|| format!("{} Memory", name)));
                            let new_body = body
                                .unwrap_or_else(|| existing.as_ref().map(|n| n.body.clone()).unwrap_or_default());
                            let note = task::note::Note {
                                slug: "memory".to_string(),
                                title: new_title,
                                body: new_body,
                            };
                            task::note::write_note(&agents_dir, &note)
                                .map(|p| println!("{}", p.display()))
                                .map_err(|e| (1, e))
                        }
                    }
                }
            }
        }

        Some(Command::Add { title, priority, due, project, tags, agent, description, instructions, quadrant, delegate, follow_up }) => {
            let msg = task::commands::add_as(&path, task::commands::AddArgs {
                title, priority, due, project, tags, agent, description, instructions, quadrant, delegate, follow_up,
            }, task::commands::cli_actor())?;
            println!("{}", msg);
            Ok(())
        }

        Some(Command::List { status, agent, project, tag, due_before, delegate, services }) => {
            let msg = task::commands::list(&path, task::commands::ListArgs {
                status, agent, project, tag, due_before, delegate, services,
            })?;
            println!("{}", msg);
            Ok(())
        }

        Some(Command::Show { id }) => {
            println!("{}", task::commands::show(&path, id)?);
            Ok(())
        }

        Some(Command::Edit { id, title, priority, due, project, tags, agent, description, instructions, effort, work_status, recur, service, no_service, quadrant, delegate, follow_up, force }) => {
            let service = if service { Some(true) } else if no_service { Some(false) } else { None };
            let msg = task::commands::edit_as(&path, id, task::commands::EditArgs {
                title, priority, due, project, tags, agent, description, instructions, effort, work_status, recur, service, quadrant, delegate, follow_up,
            }, task::commands::cli_actor(), force)?;
            println!("{}", msg);
            Ok(())
        }

        Some(Command::Service { subcommand }) => {
            println!("{}", task::commands::service(&path, subcommand, task::agent::env_agent().as_deref())?);
            Ok(())
        }

        Some(Command::Done { id }) => {
            println!("{}", task::commands::done_as(&path, id, task::commands::cli_actor())?);
            Ok(())
        }

        Some(Command::Reopen { id, force }) => {
            println!("{}", task::commands::reopen_as(&path, id, task::commands::cli_actor(), force)?);
            Ok(())
        }

        Some(Command::Rm { id }) => {
            println!("{}", task::commands::rm(&path, id)?);
            Ok(())
        }

        // These subcommands are only handled by the `task` binary.
        Some(Command::Whoami { json }) => {
            let cwd = std::env::current_dir().map_err(|e| (1, e.to_string()))?;
            let config = task::config::config_path();
            let identity = config
                .as_deref()
                .and_then(|c| task::agent::identity(task::agent::env_agent().as_deref(), c, &cwd))
                .or_else(|| {
                    task::agent::env_agent().map(|name| task::agent::Identity {
                        name,
                        source: task::agent::Source::Env,
                        dir: None,
                    })
                })
                .ok_or_else(|| {
                    (1, "No agent identity: set TASK_AGENT, or run from a directory under an agent-<name> profile".to_string())
                })?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({"agent": identity.name, "source": identity.source.label(), "dir": identity.dir})
                );
            } else {
                println!("agent: {}\nsource: {}", identity.name, identity.source.label());
                if let Some(dir) = &identity.dir {
                    println!("dir: {}", dir);
                }
            }
            Ok(())
        }

        Some(Command::Next { agent, limit, json }) => {
            let agent = match agent.or_else(task::agent::env_agent) {
                Some(a) => a,
                None => {
                    let cwd = std::env::current_dir().map_err(|e| (1, e.to_string()))?;
                    task::config::config_path()
                        .and_then(|c| task::config::find_agent_for_cwd_from(&c, &cwd))
                        .ok_or_else(|| (1, "No agent given: pass --agent, set TASK_AGENT, or run from a directory under an agent-<name> profile".to_string()))?
                }
            };
            let notes_dir = task::db::resolve_notes_dir(&path);
            println!("{}", task::commands::next(&path, &notes_dir, task::commands::NextArgs { agent, limit, json })?);
            Ok(())
        }

        Some(Command::Serve | Command::Setup | Command::RefreshFiles { .. } | Command::Update { .. }) => {
            Err((2, "this subcommand is only available in the `task` binary".to_string()))
        }
    }
}
