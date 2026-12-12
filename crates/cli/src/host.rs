//! `chro host ...`

use std::process::ExitCode;

use clap::Subcommand;
use server_contract::operator::{
    api::{NewHost, UpdateHost},
    routes, ErrorBody, ErrorCode,
};

use super::{
    client::Client,
    output::{fail, finish, Failure, Mode},
    session::prompt_text,
};

#[derive(Subcommand, Debug)]
pub enum HostCommand {
    /// List remote hosts and whether each answers
    List,
    /// Add a remote host; it is probed with the key before it is saved
    Add {
        /// Name used with `session delegate --location`
        name: String,
        /// The host's API address, e.g. http://ops-box:8642
        url: String,
        /// The host's API key; `-` reads it from stdin so it stays out of
        /// the process list
        #[arg(long)]
        key: String,
    },
    /// Change a remote host; only the flags given change
    Set {
        /// Name or id
        host: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        url: Option<String>,
        /// A new API key; `-` reads it from stdin
        #[arg(long)]
        key: Option<String>,
        /// Take new sessions again
        #[arg(long, conflicts_with = "disable")]
        enable: bool,
        /// Take no new sessions
        #[arg(long)]
        disable: bool,
    },
    /// Remove a remote host; sessions on it stay
    Remove {
        /// Name or id
        host: String,
    },
    /// Probe a remote host now
    Check {
        /// Name or id
        host: String,
    },
}

pub(crate) fn run(command: HostCommand, client: Result<Client, ErrorBody>, mode: Mode) -> ExitCode {
    let c = match client {
        Ok(client) => client,
        Err(err) => return fail(mode, err),
    };
    match command {
        HostCommand::List => finish(mode, c.call(&routes::HOSTS, &[], &[], None)),
        HostCommand::Add { name, url, key } => finish(
            mode,
            prompt_text(key).map_err(Failure::from).and_then(|key| {
                let key = key.trim().to_string();
                c.call(
                    &routes::HOST_ADD,
                    &[],
                    &[],
                    Some(&NewHost { name, url, key }),
                )
            }),
        ),
        HostCommand::Set {
            host,
            name,
            url,
            key,
            enable,
            disable,
        } => finish(
            mode,
            (|| {
                let body = UpdateHost {
                    name,
                    url,
                    key: key
                        .map(prompt_text)
                        .transpose()?
                        .map(|k| k.trim().to_string()),
                    enabled: (enable || disable).then_some(enable),
                };
                if body == UpdateHost::default() {
                    return Err(Failure::from(ErrorBody::new(
                        ErrorCode::Usage,
                        "nothing to change: pass --name, --url, --key, --enable, or --disable",
                    )));
                }
                c.call(&routes::HOST_UPDATE, &[&host], &[], Some(&body))
            })(),
        ),
        HostCommand::Remove { host } => {
            finish(mode, c.call(&routes::HOST_REMOVE, &[&host], &[], None))
        }
        HostCommand::Check { host } => {
            finish(mode, c.call(&routes::HOST_CHECK, &[&host], &[], None))
        }
    }
}
