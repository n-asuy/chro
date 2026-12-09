//! `chro automation ...`

use std::process::ExitCode;

use chrono::{DateTime, Utc};
use clap::{Args, Subcommand};
use server_contract::operator::{
    api::{AutomationSchedule, NewAutomation, UpdateAutomation},
    routes::{self, NoBody},
    ErrorBody, ErrorCode,
};

use super::{
    client::Client,
    output::{fail, finish, Mode},
    project::cwd_project_selector,
    session::{prompt_text, AgentArgs},
};

/// When it runs: exactly one of these.
#[derive(Args, Debug, Default)]
#[group(multiple = false)]
pub struct ScheduleArgs {
    /// Every N minutes (at least 5)
    #[arg(long, value_name = "MINUTES")]
    every: Option<u32>,
    /// Every day at HH:MM
    #[arg(long, value_name = "HH:MM")]
    daily: Option<String>,
    /// Monday to Friday at HH:MM
    #[arg(long, value_name = "HH:MM")]
    weekdays: Option<String>,
    /// Once a week, e.g. mon@09:00 (sun, mon, tue, wed, thu, fri, sat)
    #[arg(long, value_name = "DAY@HH:MM")]
    weekly: Option<String>,
    /// Once, at an RFC 3339 time such as 2026-12-01T09:00:00+09:00
    #[arg(long, value_name = "TIME")]
    at: Option<String>,
    /// An RFC 5545 rule (FREQ, INTERVAL, BYDAY, BYHOUR, BYMINUTE, BYMONTHDAY)
    #[arg(long, value_name = "RULE")]
    rrule: Option<String>,
}

fn usage(message: impl Into<String>) -> ErrorBody {
    ErrorBody::new(ErrorCode::Usage, message)
}

fn weekday(name: &str) -> Result<u8, ErrorBody> {
    let names = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    let lower = name.trim().to_ascii_lowercase();
    if let Ok(n) = lower.parse::<u8>() {
        if n <= 6 {
            return Ok(n);
        }
    }
    names
        .iter()
        .position(|day| lower.starts_with(day))
        .map(|n| n as u8)
        .ok_or_else(|| usage(format!("unknown weekday '{name}'; use sun, mon, ... sat")))
}

impl ScheduleArgs {
    fn schedule(self) -> Result<Option<AutomationSchedule>, ErrorBody> {
        Ok(Some(if let Some(minutes) = self.every {
            AutomationSchedule::Interval { minutes }
        } else if let Some(time) = self.daily {
            AutomationSchedule::Daily { time }
        } else if let Some(time) = self.weekdays {
            AutomationSchedule::Weekdays { time }
        } else if let Some(spec) = self.weekly {
            let (day, time) = spec
                .split_once('@')
                .ok_or_else(|| usage(format!("--weekly '{spec}' must look like mon@09:00")))?;
            AutomationSchedule::Weekly {
                weekday: weekday(day)?,
                time: time.to_string(),
            }
        } else if let Some(at) = self.at {
            let at = DateTime::parse_from_rfc3339(&at)
                .map_err(|_| usage(format!("--at '{at}' must be an RFC 3339 time")))?;
            AutomationSchedule::Once {
                at: at.with_timezone(&Utc),
            }
        } else if let Some(rrule) = self.rrule {
            AutomationSchedule::Custom { rrule }
        } else {
            return Ok(None);
        }))
    }
}

#[derive(Subcommand, Debug)]
pub enum AutomationCommand {
    /// List automations with their next run and last result
    List,
    /// Show an automation and its recent runs
    Show { automation: String },
    /// Schedule a prompt; each run is a turn in a session and only runs with
    /// something to report (or that failed) reach the inbox
    Create {
        /// What the agent does on each run; `-` reads it from stdin
        #[arg(long)]
        prompt: String,
        #[command(flatten)]
        schedule: ScheduleArgs,
        /// IANA time zone for the wall-clock times; defaults to this machine's
        #[arg(long)]
        timezone: Option<String>,
        /// Name shown in lists; defaults to the prompt's first line
        #[arg(long)]
        name: Option<String>,
        /// Project to run in (slug, id, or path:<dir>); defaults to the
        /// repository or folder of the current directory
        #[arg(long)]
        project: Option<String>,
        /// Continue this session on every run (e.g. self)
        #[arg(long, conflicts_with = "new_session_each_run")]
        session: Option<String>,
        /// Start a new session for every run instead of continuing one
        #[arg(long)]
        new_session_each_run: bool,
        /// Run in the project folder instead of a worktree of its own
        #[arg(long)]
        no_worktree: bool,
        /// Shell command run in the project first; the run is skipped unless
        /// it exits 0
        #[arg(long)]
        precheck: Option<String>,
        /// Which runs reach the inbox: reported (default), always, failed, never
        #[arg(long)]
        notify: Option<String>,
        #[command(flatten)]
        agent: AgentArgs,
        /// Create it paused
        #[arg(long)]
        disabled: bool,
    },
    /// Change an automation; only the flags given change
    Edit {
        automation: String,
        #[arg(long)]
        prompt: Option<String>,
        #[command(flatten)]
        schedule: ScheduleArgs,
        #[arg(long)]
        timezone: Option<String>,
        #[arg(long)]
        name: Option<String>,
        /// Shell command run first; an empty string removes it
        #[arg(long)]
        precheck: Option<String>,
        #[arg(long)]
        notify: Option<String>,
        #[command(flatten)]
        agent: AgentArgs,
    },
    /// Stop scheduling an automation
    Pause { automation: String },
    /// Schedule a paused automation again, from now on
    Resume { automation: String },
    /// Run an automation now, skipping its precheck
    Run { automation: String },
    /// Delete an automation; the sessions it ran in stay
    Remove { automation: String },
}

pub(crate) fn run(
    command: AutomationCommand,
    client: Result<Client, ErrorBody>,
    mode: Mode,
) -> ExitCode {
    let c = match client {
        Ok(client) => client,
        Err(err) => return fail(mode, err),
    };
    let toggle = |automation: String, enabled: bool| {
        let body = UpdateAutomation {
            enabled: Some(enabled),
            ..UpdateAutomation::default()
        };
        c.call(&routes::AUTOMATION_UPDATE, &[&automation], &[], Some(&body))
    };
    match command {
        AutomationCommand::List => finish(
            mode,
            c.call(&routes::AUTOMATIONS, &[], &[], None::<&NoBody>),
        ),
        AutomationCommand::Show { automation } => {
            finish(mode, c.call(&routes::AUTOMATION, &[&automation], &[], None))
        }
        AutomationCommand::Create {
            prompt,
            schedule,
            timezone,
            name,
            project,
            session,
            new_session_each_run,
            no_worktree,
            precheck,
            notify,
            agent,
            disabled,
        } => finish(
            mode,
            (|| {
                let schedule = schedule.schedule()?.ok_or_else(|| {
                    usage("say when: --every, --daily, --weekdays, --weekly, --at or --rrule")
                })?;
                let body = NewAutomation {
                    project: match project {
                        Some(project) => project,
                        None => cwd_project_selector()?,
                    },
                    prompt: prompt_text(prompt)?,
                    schedule,
                    timezone,
                    name,
                    agent: agent.into(),
                    session,
                    new_session_each_run,
                    worktree: no_worktree.then_some(false),
                    precheck,
                    notify,
                    disabled,
                };
                c.call(&routes::AUTOMATION_CREATE, &[], &[], Some(&body))
            })(),
        ),
        AutomationCommand::Edit {
            automation,
            prompt,
            schedule,
            timezone,
            name,
            precheck,
            notify,
            agent,
        } => finish(
            mode,
            (|| {
                let agent: server_contract::operator::api::AgentChoice = agent.into();
                let body = UpdateAutomation {
                    name,
                    prompt: prompt.map(prompt_text).transpose()?,
                    schedule: schedule.schedule()?,
                    timezone,
                    agent: (!agent.is_default()).then_some(agent),
                    precheck,
                    notify,
                    enabled: None,
                };
                c.call(&routes::AUTOMATION_UPDATE, &[&automation], &[], Some(&body))
            })(),
        ),
        AutomationCommand::Pause { automation } => finish(mode, toggle(automation, false)),
        AutomationCommand::Resume { automation } => finish(mode, toggle(automation, true)),
        AutomationCommand::Run { automation } => finish(
            mode,
            c.call(&routes::AUTOMATION_RUN, &[&automation], &[], None),
        ),
        AutomationCommand::Remove { automation } => finish(
            mode,
            c.call(&routes::AUTOMATION_REMOVE, &[&automation], &[], None),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(f: impl FnOnce(&mut ScheduleArgs)) -> ScheduleArgs {
        let mut a = ScheduleArgs::default();
        f(&mut a);
        a
    }

    #[test]
    fn schedule_flags_become_wire_schedules() {
        assert_eq!(
            args(|a| a.weekly = Some("Wed@18:30".into()))
                .schedule()
                .unwrap(),
            Some(AutomationSchedule::Weekly {
                weekday: 3,
                time: "18:30".into()
            })
        );
        assert_eq!(
            args(|a| a.every = Some(15)).schedule().unwrap(),
            Some(AutomationSchedule::Interval { minutes: 15 })
        );
        assert_eq!(args(|_| {}).schedule().unwrap(), None);
        assert_eq!(
            args(|a| a.weekly = Some("someday@9:00".into()))
                .schedule()
                .unwrap_err()
                .code,
            ErrorCode::Usage
        );
        assert_eq!(
            args(|a| a.at = Some("tomorrow".into()))
                .schedule()
                .unwrap_err()
                .code,
            ErrorCode::Usage
        );
    }
}
