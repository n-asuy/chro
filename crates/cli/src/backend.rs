//! Operate the selected backend without assuming how its launcher starts it.
use std::{process::ExitCode, time::Duration};

use clap::Subcommand;
use serde::Serialize;
use server_contract::operator::{routes, runtime_file, ErrorBody, ErrorCode};

use super::{
    client::{Answer, Client},
    discovery::{process_alive, Target},
    output::{fail, finish, Failure, Human, Mode},
};

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum BackendCommand {
    /// Show identity, uptime, running turns and connections
    Status,
    /// Shut down at the next idle point, continuing to accept turns
    Drain,
    /// Interrupt all running turns and shut down
    Stop,
    /// Wait for shutdown and report the next launcher step
    Restart {
        /// Interrupt turns immediately instead of draining
        #[arg(long)]
        now: bool,
    },
    /// Print the last lines of the server log
    Logs {
        /// Number of lines (default 200, maximum 2000)
        #[arg(long, value_name = "N")]
        lines: Option<usize>,
    },
}

pub(crate) fn run(
    command: BackendCommand,
    client: Result<Client, ErrorBody>,
    mode: Mode,
) -> ExitCode {
    let c = match client {
        Ok(client) => client,
        Err(err) => return fail(mode, err),
    };
    match command {
        BackendCommand::Status => finish(mode, c.call(&routes::BACKEND_STATUS, &[], &[], None)),
        BackendCommand::Drain => finish(mode, c.call(&routes::BACKEND_DRAIN, &[], &[], None)),
        BackendCommand::Stop => finish(mode, c.call(&routes::BACKEND_STOP, &[], &[], None)),
        BackendCommand::Restart { now } => finish(mode, restart(&c, now)),
        BackendCommand::Logs { lines } => {
            let query = lines.map(|n| ("lines", n.to_string()));
            finish(
                mode,
                c.call(&routes::BACKEND_LOGS, &[], query.as_slice(), None),
            )
        }
    }
}

#[derive(Serialize)]
struct Restart {
    status: &'static str,
    message: &'static str,
}

impl Human for Restart {
    fn human(&self) -> String {
        self.message.to_owned()
    }
}

const REPLACED: Restart = Restart {
    status: "replaced",
    message: "A new backend has been published. Run chro backend status to inspect it.",
};

fn restart(c: &Client, now: bool) -> Result<Answer<Restart>, Failure> {
    let meta = if now {
        c.call(&routes::BACKEND_STOP, &[], &[], None)?.meta
    } else {
        c.call(&routes::BACKEND_DRAIN, &[], &[], None)?.meta
    };
    // Stay pinned to the original target. Rediscovery here could select an
    // unrelated profile, and a new process may use a different credential.
    let result = loop {
        match c.target() {
            Target::Local { path, file } => match runtime_file::read(path) {
                Ok(current) if current.runtime_id != file.runtime_id => break REPLACED,
                Ok(_) if process_alive(file.pid) => {}
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                    return Err(ErrorBody::new(ErrorCode::Internal, err.to_string()).into());
                }
                _ => break Restart {
                    status: "retired",
                    message: "Backend retired. Open Chro or start chro-server with the same profile to bring it back.",
                },
            },
            Target::Remote { .. } => match c.call(&routes::BACKEND_STATUS, &[], &[], None) {
                Ok(answer) if answer.meta.runtime_id != meta.runtime_id => break REPLACED,
                Ok(_) => {}
                Err(failure) => {
                    let err = failure.into_error();
                    if err.code != ErrorCode::Unreachable {
                        return Err(err.into());
                    }
                    break Restart {
                        status: "disconnected",
                        message: "Remote backend disconnected. Check its status on the host and restart it there if needed.",
                    };
                }
            },
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    Ok(Answer { result, meta })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::{Commands, TerminalCli};
    use clap::Parser;
    use server_contract::operator::api::BackendLogsView;

    #[test]
    fn backend_options_and_output_modes() {
        for (args, expected) in [
            (
                vec!["restart", "--now", "--json"],
                BackendCommand::Restart { now: true },
            ),
            (
                vec!["restart", "--human"],
                BackendCommand::Restart { now: false },
            ),
            (
                vec!["logs", "--lines", "26", "--human"],
                BackendCommand::Logs { lines: Some(26) },
            ),
            (vec!["logs", "--json"], BackendCommand::Logs { lines: None }),
        ] {
            let parsed = TerminalCli::try_parse_from(
                ["chro", "backend"].into_iter().chain(args.iter().copied()),
            )
            .unwrap();
            assert_eq!(parsed.global.json, args.contains(&"--json"));
            assert_eq!(parsed.global.human, args.contains(&"--human"));
            let Some(Commands::Backend { command }) = parsed.command else {
                panic!()
            };
            assert_eq!(command, expected);
        }
        assert!(TerminalCli::try_parse_from(["chro", "backend", "drain", "--now"]).is_err());
    }

    #[test]
    fn human_logs_preserve_line_order() {
        let logs = BackendLogsView {
            log_path: "server.log".into(),
            lines: vec!["first".into(), "last".into()],
        };
        assert_eq!(logs.human(), "first\nlast");
    }
}
