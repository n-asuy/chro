//! `chro session ...`

use std::{
    io::Read,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use clap::{Subcommand, ValueEnum};
use server_contract::operator::{
    api::*,
    routes::{self, NoBody},
    ErrorBody, ErrorCode,
};

use super::{
    client::Client,
    output::{finish, Failure, Mode},
    project::cwd_project_selector,
};

#[derive(Subcommand, Debug)]
pub enum SessionCommand {
    /// List sessions, most recently updated first
    List {
        /// Only sessions of this project (slug, id, or path:<dir>)
        #[arg(long)]
        project: Option<String>,
        /// Only sessions in this state
        #[arg(long, value_enum)]
        state: Option<StateArg>,
        /// Only sessions whose latest outcome is this status
        #[arg(long)]
        status: Option<String>,
        /// How many sessions to show
        #[arg(long, default_value_t = DEFAULT_SESSION_LIMIT)]
        limit: u32,
    },
    /// Show one session: state, branch, note, queue, parent and children
    Show {
        /// self, parent, a slug or slug prefix, or an id
        session: String,
    },
    /// Start a new session and its first turn
    New {
        /// The task for the agent; `-` reads it from stdin
        #[arg(long)]
        prompt: String,
        /// Project to run in (slug, id, or path:<dir>); defaults to the
        /// repository or folder of the current directory
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        agent: AgentArgs,
        /// Title instead of one derived from the prompt
        #[arg(long)]
        title: Option<String>,
        /// Attach another session as context (repeatable)
        #[arg(long = "ref", value_name = "SESSION")]
        refs: Vec<String>,
        /// Show an image file to the agent with the prompt (repeatable)
        #[arg(long = "image", value_name = "FILE")]
        images: Vec<PathBuf>,
        /// Create the session without starting a turn
        #[arg(long)]
        no_start: bool,
    },
    /// Hand part of a session's work to a new session; the delegating session
    /// is woken with the results once every session it delegated has finished
    Delegate {
        /// The brief for the new session; `-` reads it from stdin
        #[arg(long)]
        prompt: String,
        /// The delegating session
        #[arg(long, default_value = "self")]
        from: String,
        /// Use the parent's live local Git checkout (Codex read-only by default).
        /// Omit for a separate worktree.
        #[arg(long, value_parser = ["same"])]
        workspace: Option<String>,
        /// Let the shared child edit after the current writer's turn ends.
        /// Finish your turn after delegating so the child can start.
        #[arg(long, requires = "workspace")]
        edit: bool,
        #[command(flatten)]
        agent: AgentArgs,
        /// Where the new session runs: computer (default), cloud, or a remote
        /// host by name or id. A remote host runs its own Hermes agent, with
        /// no worktree or diff here
        #[arg(long)]
        location: Option<String>,
    },
    /// Move an idle session under a new delegator for future reports
    Reparent {
        /// Session whose parent changes
        session: String,
        /// Expected current parent, or none for an independent session
        #[arg(long)]
        from: String,
        /// New parent in the same project
        #[arg(long)]
        to: String,
    },
    /// Branch a session from its latest finished turn into a new session
    Fork {
        session: String,
        /// First message of the fork; without one the fork waits idle
        #[arg(long)]
        prompt: Option<String>,
    },
    /// Send a message: starts a turn when the session is idle, otherwise
    /// queues it behind the current turn
    Send {
        session: String,
        /// The message; `-` reads it from stdin
        #[arg(long)]
        prompt: String,
        /// Fail with session_busy instead of queueing behind a running turn
        #[arg(long, conflicts_with = "now")]
        no_queue: bool,
        /// Stop the running turn and run this message next, ahead of anything
        /// queued
        #[arg(long)]
        now: bool,
        /// Attach another session as context (repeatable)
        #[arg(long = "ref", value_name = "SESSION")]
        refs: Vec<String>,
        /// Show an image file to the agent with the message (repeatable)
        #[arg(long = "image", value_name = "FILE")]
        images: Vec<PathBuf>,
    },
    /// Wait until a session is idle, needs input, or either
    Wait {
        session: String,
        /// idle: no turn running and nothing queued; input: suspended on an
        /// approval or question; settled: whichever comes first
        #[arg(long = "for", value_enum)]
        condition: WaitArg,
        /// Give up after this long, e.g. 90s, 30m, 2h (at most 2h)
        #[arg(long, default_value = "30m", value_parser = parse_duration)]
        timeout: Duration,
    },
    /// Read the conversation; pass a previous next_cursor as --since to read
    /// only what came after it
    Read {
        session: String,
        #[arg(long)]
        since: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
        #[arg(long, value_enum, default_value_t = ReadFormat::Entries)]
        format: ReadFormat,
    },
    /// Stop the running turn and discard queued messages
    Cancel { session: String },
    /// Withdraw one queued message before it becomes a turn
    Unqueue {
        session: String,
        /// Id of the queued message (as listed by `session show`), or a unique prefix of 3+ characters
        message: String,
    },
    /// Change a session's title, status, note, or icon; status cancelled
    /// archives it and any other status restores it
    Set {
        session: String,
        #[arg(long)]
        title: Option<String>,
        /// pending, in_progress, completed, failed, or cancelled
        #[arg(long)]
        status: Option<String>,
        /// Short status line shown on the session's row; "" clears it
        #[arg(long)]
        note: Option<String>,
        /// Icon on the session's row, e.g. bug or rocket; "" clears it
        #[arg(long)]
        icon: Option<String>,
    },
    /// Delete a session that is not working, with the worktrees only it
    /// uses; its branch and run logs stay
    Delete {
        session: String,
        /// Show what would be removed without deleting anything
        #[arg(long)]
        dry_run: bool,
    },
    /// List what a session references (or, with --inbound, what references it)
    Refs {
        session: String,
        #[arg(long)]
        inbound: bool,
    },
    /// Show what merging the session would bring into its target branch
    Diff { session: String },
    /// Merge the session's branch into its target branch
    Merge {
        session: String,
        #[arg(short = 'm', long = "message")]
        message: Option<String>,
    },
    /// Show a cloud turn's result that came back to a checkout which changed
    /// while the turn ran: the files each side changed
    Result { session: String },
    /// Choose what to do with the waiting cloud result: merge it into this
    /// computer's changes, replace them with it, or keep them. Nothing is
    /// lost: the side not taken stays under a ref
    Resolve {
        session: String,
        #[command(flatten)]
        choice: ChoiceArgs,
        /// The result's turn as `session result` showed it; defaults to the
        /// one waiting now
        #[arg(long)]
        turn: Option<uuid::Uuid>,
    },
    /// Rebase the session's branch onto a base branch
    Rebase {
        session: String,
        /// Defaults to the session's target branch
        #[arg(long, conflicts_with = "abort")]
        onto: Option<String>,
        /// Give up a rebase that stopped on conflicts and restore the branch
        #[arg(long)]
        abort: bool,
    },
}

/// Exactly one way to take a waiting cloud result.
#[derive(clap::Args, Debug, Clone)]
#[group(required = true, multiple = false)]
pub struct ChoiceArgs {
    /// Merge the result into this computer's changes
    #[arg(long)]
    merge: bool,
    /// Take the result; this computer's changes are set aside under a ref
    #[arg(long)]
    replace: bool,
    /// Keep this computer's changes; the result stays under its ref
    #[arg(long)]
    keep: bool,
}

impl ChoiceArgs {
    fn choice(&self) -> CloudChoice {
        if self.merge {
            CloudChoice::Merge
        } else if self.replace {
            CloudChoice::Replace
        } else {
            CloudChoice::Keep
        }
    }
}

#[derive(clap::Args, Debug, Clone, Default)]
pub struct AgentArgs {
    /// claude, codex, pi, gemini, or grok; antigravity; defaults to the app's setting
    #[arg(long)]
    pub agent: Option<String>,
    /// Model id passed to the agent
    #[arg(long)]
    pub model: Option<String>,
    /// Reasoning effort: low, medium, high, xhigh, max, or ultra (per model)
    #[arg(long)]
    pub effort: Option<String>,
}

impl From<AgentArgs> for AgentChoice {
    fn from(args: AgentArgs) -> Self {
        AgentChoice {
            agent: args.agent,
            model: args.model,
            effort: args.effort,
        }
    }
}

#[derive(ValueEnum, Debug, Clone, Copy)]
pub enum StateArg {
    Idle,
    Running,
    AwaitingInput,
}

impl From<StateArg> for SessionState {
    fn from(arg: StateArg) -> Self {
        match arg {
            StateArg::Idle => SessionState::Idle,
            StateArg::Running => SessionState::Running,
            StateArg::AwaitingInput => SessionState::AwaitingInput,
        }
    }
}

#[derive(ValueEnum, Debug, Clone, Copy)]
pub enum WaitArg {
    Idle,
    Input,
    Settled,
}

impl From<WaitArg> for WaitFor {
    fn from(arg: WaitArg) -> Self {
        match arg {
            WaitArg::Idle => WaitFor::Idle,
            WaitArg::Input => WaitFor::Input,
            WaitArg::Settled => WaitFor::Settled,
        }
    }
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadFormat {
    /// Structured entries with cursors
    Entries,
    /// The whole conversation as Markdown
    Markdown,
}

/// `90s`, `30m`, `2h`, or bare seconds.
pub(crate) fn parse_duration(raw: &str) -> Result<Duration, String> {
    let raw = raw.trim();
    let (number, unit) = match raw.find(|c: char| !c.is_ascii_digit()) {
        Some(split) => raw.split_at(split),
        None => (raw, "s"),
    };
    let value: u64 = number
        .parse()
        .map_err(|_| format!("'{raw}' is not a duration like 90s, 30m or 2h"))?;
    let seconds = match unit {
        "ms" => return Ok(Duration::from_millis(value)),
        "s" => value,
        "m" => value * 60,
        "h" => value * 3600,
        _ => return Err(format!("'{raw}' is not a duration like 90s, 30m or 2h")),
    };
    Ok(Duration::from_secs(seconds))
}

/// Upload each image file; their ids go with the message that shows them.
pub(crate) fn upload_images(c: &Client, files: &[PathBuf]) -> Result<Vec<uuid::Uuid>, Failure> {
    files
        .iter()
        .enumerate()
        .map(|(index, file)| {
            let body = image_upload(file)?;
            c.call_part(&format!("image-{index}"), &routes::IMAGE_UPLOAD, &body)
                .map(|answer| answer.result.id)
        })
        .collect()
}

fn image_upload(file: &Path) -> Result<ImageUpload, ErrorBody> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let usage = |message: String| ErrorBody::new(ErrorCode::Usage, message);
    let data = std::fs::read(file)
        .map_err(|err| usage(format!("reading image {}: {err}", file.display())))?;
    if data.len() > MAX_IMAGE_BYTES {
        return Err(usage(format!(
            "image {} is {} MB; the most is {} MB",
            file.display(),
            data.len() / (1024 * 1024),
            MAX_IMAGE_BYTES / (1024 * 1024)
        )));
    }
    let name = file
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| usage(format!("{} is not a file", file.display())))?;
    Ok(ImageUpload {
        name,
        data: STANDARD.encode(data),
    })
}

/// The prompt text, read from stdin when given as `-`.
pub(crate) fn prompt_text(raw: String) -> Result<String, ErrorBody> {
    if raw != "-" {
        return Ok(raw);
    }
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).map_err(|err| {
        ErrorBody::new(
            ErrorCode::Usage,
            format!("reading the prompt from stdin: {err}"),
        )
    })?;
    Ok(text)
}

pub(crate) fn run(
    command: SessionCommand,
    client: Result<Client, ErrorBody>,
    mode: Mode,
) -> ExitCode {
    let client = match client {
        Ok(client) => client,
        Err(err) => return super::output::fail(mode, err),
    };
    let c = &client;
    match command {
        SessionCommand::List {
            project,
            state,
            status,
            limit,
        } => {
            let mut query = vec![("limit", limit.to_string())];
            if let Some(project) = project {
                query.push(("project", project));
            }
            if let Some(state) = state {
                query.push(("state", SessionState::from(state).as_str().to_string()));
            }
            if let Some(status) = status {
                query.push(("status", status));
            }
            finish(
                mode,
                c.call(&routes::SESSIONS, &[], &query, None::<&NoBody>),
            )
        }
        SessionCommand::Show { session } => {
            finish(mode, c.call(&routes::SESSION, &[&session], &[], None))
        }
        SessionCommand::New {
            prompt,
            project,
            agent,
            title,
            refs,
            images,
            no_start,
        } => finish(
            mode,
            (|| {
                let prompt = prompt_text(prompt)?;
                let body = NewSession {
                    project: match project {
                        Some(project) => project,
                        None => cwd_project_selector()?,
                    },
                    images: upload_images(c, &images)?,
                    prompt,
                    title,
                    agent: agent.into(),
                    refs,
                    start: !no_start,
                };
                c.call(&routes::SESSION_CREATE, &[], &[], Some(&body))
            })(),
        ),
        SessionCommand::Delegate {
            prompt,
            from,
            agent,
            location,
            workspace,
            edit,
        } => finish(
            mode,
            prompt_text(prompt)
                .map_err(Failure::from)
                .and_then(|prompt| {
                    c.call(
                        &routes::SESSION_DELEGATE,
                        &[&from],
                        &[],
                        Some(&Delegate {
                            prompt,
                            workspace: workspace.map(|_| {
                                if edit {
                                    DelegateWorkspace::SameEdit
                                } else {
                                    DelegateWorkspace::Same
                                }
                            }),
                            agent: agent.into(),
                            location,
                        }),
                    )
                }),
        ),
        SessionCommand::Reparent { session, from, to } => finish(
            mode,
            c.call(
                &routes::SESSION_REPARENT,
                &[&session],
                &[],
                Some(&Reparent { from, to }),
            ),
        ),
        SessionCommand::Fork { session, prompt } => finish(
            mode,
            prompt
                .map(prompt_text)
                .transpose()
                .map_err(Failure::from)
                .and_then(|prompt| {
                    c.call(
                        &routes::SESSION_FORK,
                        &[&session],
                        &[],
                        Some(&Fork { prompt }),
                    )
                }),
        ),
        SessionCommand::Send {
            session,
            prompt,
            no_queue,
            now,
            refs,
            images,
        } => finish(
            mode,
            (|| {
                let body = SendMessage {
                    prompt: prompt_text(prompt)?,
                    when_busy: when_busy(no_queue, now),
                    refs,
                    images: upload_images(c, &images)?,
                };
                c.call(&routes::SESSION_SEND, &[&session], &[], Some(&body))
            })(),
        ),
        SessionCommand::Wait {
            session,
            condition,
            timeout,
        } => {
            let timeout = timeout.min(Duration::from_millis(MAX_WAIT_MS));
            let query = [
                ("for", WaitFor::from(condition).as_str().to_string()),
                ("timeout_ms", timeout.as_millis().to_string()),
            ];
            finish(
                mode,
                c.call_waiting(&routes::SESSION_WAIT, &[&session], &query, timeout),
            )
        }
        SessionCommand::Read {
            session,
            since,
            limit,
            format,
        } => match format {
            ReadFormat::Markdown => finish(
                mode,
                c.call(&routes::SESSION_TRANSCRIPT, &[&session], &[], None),
            ),
            ReadFormat::Entries => {
                let mut query = Vec::new();
                if let Some(since) = since {
                    query.push(("since", since));
                }
                if let Some(limit) = limit {
                    query.push(("limit", limit.to_string()));
                }
                finish(
                    mode,
                    c.call(&routes::SESSION_ENTRIES, &[&session], &query, None),
                )
            }
        },
        SessionCommand::Cancel { session } => finish(
            mode,
            c.call(&routes::SESSION_CANCEL, &[&session], &[], None),
        ),
        SessionCommand::Unqueue { session, message } => finish(
            mode,
            c.call(&routes::SESSION_UNQUEUE, &[&session, &message], &[], None),
        ),
        SessionCommand::Set {
            session,
            title,
            status,
            note,
            icon,
        } => {
            let body = UpdateSession {
                title,
                status,
                note,
                icon,
            };
            if body == UpdateSession::default() {
                return super::output::fail(
                    mode,
                    ErrorBody::new(
                        ErrorCode::Usage,
                        "nothing to change: pass --title, --status, --note, or --icon",
                    ),
                );
            }
            finish(
                mode,
                c.call(&routes::SESSION_UPDATE, &[&session], &[], Some(&body)),
            )
        }
        SessionCommand::Refs { session, inbound } => {
            let direction = if inbound { "inbound" } else { "outbound" };
            finish(
                mode,
                c.call(
                    &routes::SESSION_REFS,
                    &[&session],
                    &[("direction", direction.to_string())],
                    None,
                ),
            )
        }
        SessionCommand::Diff { session } => {
            finish(mode, c.call(&routes::SESSION_DIFF, &[&session], &[], None))
        }
        SessionCommand::Merge { session, message } => finish(
            mode,
            c.call(
                &routes::SESSION_MERGE,
                &[&session],
                &[],
                Some(&Merge { message }),
            ),
        ),
        SessionCommand::Rebase {
            session,
            abort: true,
            ..
        } => finish(
            mode,
            c.call(&routes::SESSION_REBASE_ABORT, &[&session], &[], None),
        ),
        SessionCommand::Rebase { session, onto, .. } => finish(
            mode,
            c.call(
                &routes::SESSION_REBASE,
                &[&session],
                &[],
                Some(&Rebase { onto }),
            ),
        ),
        SessionCommand::Result { session } => finish(
            mode,
            c.call(&routes::SESSION_CLOUD_RESULT, &[&session], &[], None),
        ),
        SessionCommand::Resolve {
            session,
            choice,
            turn,
        } => finish(
            mode,
            (|| {
                let turn = match turn {
                    Some(turn) => turn,
                    None => {
                        c.call(&routes::SESSION_CLOUD_RESULT, &[&session], &[], None)?
                            .result
                            .turn
                    }
                };
                let body = ResolveCloudResult {
                    turn,
                    choice: choice.choice(),
                };
                c.call(
                    &routes::SESSION_CLOUD_RESOLVE,
                    &[&session],
                    &[],
                    Some(&body),
                )
            })(),
        ),
        SessionCommand::Delete {
            session,
            dry_run: true,
        } => finish(
            mode,
            c.call(&routes::SESSION_DELETE_PLAN, &[&session], &[], None),
        ),
        SessionCommand::Delete { session, .. } => finish(
            mode,
            c.call(&routes::SESSION_DELETE, &[&session], &[], None),
        ),
    }
}

fn when_busy(no_queue: bool, now: bool) -> WhenBusy {
    match (no_queue, now) {
        (_, true) => WhenBusy::Interrupt,
        (true, false) => WhenBusy::Refuse,
        (false, false) => WhenBusy::Queue,
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;
    use crate::args::{Commands, TerminalCli};

    #[test]
    fn reparent_requires_the_expected_parent_and_a_destination() {
        let parse = |args: &[&str]| {
            TerminalCli::try_parse_from(
                ["chro", "session", "reparent", "child"]
                    .into_iter()
                    .chain(args.iter().copied()),
            )
        };
        assert!(parse(&["--to", "new"]).is_err());
        assert!(parse(&["--from", "none"]).is_err());
        assert!(matches!(
            parse(&["--from", "none", "--to", "self"]).unwrap().command,
            Some(Commands::Session { command: SessionCommand::Reparent {session, from, to} })
                if session == "child" && from == "none" && to == "self"
        ));
    }

    fn sent_when_busy(flags: &[&str]) -> Result<WhenBusy, clap::Error> {
        let args = ["chro", "session", "send", "ab12", "--prompt", "go"]
            .into_iter()
            .chain(flags.iter().copied());
        match TerminalCli::try_parse_from(args)?.command {
            Some(Commands::Session {
                command: SessionCommand::Send { no_queue, now, .. },
            }) => Ok(when_busy(no_queue, now)),
            other => panic!("parsed as {other:?}"),
        }
    }

    #[test]
    fn a_sent_message_queues_refuses_or_interrupts_by_flag() {
        assert_eq!(sent_when_busy(&[]).unwrap(), WhenBusy::Queue);
        assert_eq!(sent_when_busy(&["--no-queue"]).unwrap(), WhenBusy::Refuse);
        assert_eq!(sent_when_busy(&["--now"]).unwrap(), WhenBusy::Interrupt);
    }

    #[test]
    fn a_cloud_result_is_resolved_one_way() {
        let parse = |flags: &[&str]| {
            TerminalCli::try_parse_from(
                ["chro", "session", "resolve", "ab12"]
                    .into_iter()
                    .chain(flags.iter().copied()),
            )
        };
        match parse(&["--replace"]).unwrap().command {
            Some(Commands::Session {
                command: SessionCommand::Resolve { choice, .. },
            }) => assert_eq!(choice.choice(), CloudChoice::Replace),
            other => panic!("parsed as {other:?}"),
        }
        assert!(parse(&[]).is_err(), "a choice is required");
        assert!(parse(&["--merge", "--keep"]).is_err());
    }

    #[test]
    fn now_and_no_queue_contradict_each_other() {
        assert!(sent_when_busy(&["--now", "--no-queue"]).is_err());
    }

    #[test]
    fn durations_accept_the_units_people_type() {
        assert_eq!(parse_duration("90s").unwrap(), Duration::from_secs(90));
        assert_eq!(parse_duration("30m").unwrap(), Duration::from_secs(1800));
        assert_eq!(parse_duration("2h").unwrap(), Duration::from_secs(7200));
        assert_eq!(parse_duration("45").unwrap(), Duration::from_secs(45));
        assert_eq!(parse_duration("500ms").unwrap(), Duration::from_millis(500));
        assert!(parse_duration("soon").is_err());
        assert!(parse_duration("5d").is_err());
    }
}

#[cfg(test)]
mod shared_tests {
    use crate::args::{Commands, TerminalCli};
    use clap::Parser;

    #[test]
    fn shared_workspace_is_explicit_and_edit_requires_it() {
        let parse = |flags: &[&str]| {
            TerminalCli::try_parse_from(
                ["chro", "session", "delegate", "--prompt", "review"]
                    .into_iter()
                    .chain(flags.iter().copied()),
            )
        };
        for flags in [
            &[][..],
            &["--workspace", "same"],
            &["--workspace", "same", "--edit"],
        ] {
            let Some(Commands::Session {
                command:
                    super::SessionCommand::Delegate {
                        workspace, edit, ..
                    },
            }) = parse(flags).unwrap().command
            else {
                panic!("expected delegate");
            };
            assert_eq!(workspace.is_some(), !flags.is_empty());
            assert_eq!(edit, flags.contains(&"--edit"));
        }
        assert!(parse(&["--edit"]).is_err());
        assert!(parse(&["--workspace", "/tmp/other"]).is_err());
    }
}
