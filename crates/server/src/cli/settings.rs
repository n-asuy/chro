//! `chro settings ...`

use std::process::ExitCode;

use clap::Subcommand;
use server_contract::operator::{api::SetSetting, routes, ErrorBody};

use super::{
    client::Client,
    output::{fail, finish, Mode},
};

#[derive(Subcommand, Debug)]
pub enum SettingsCommand {
    /// List every setting with its type, value, and default
    List,
    /// Show one setting
    Get {
        /// e.g. appearance.theme or editor.font_size
        key: String,
    },
    /// Change a setting; open windows follow at once
    Set {
        key: String,
        /// As typed: true, 14, dark, or any text
        value: String,
    },
    /// Put a setting back to its default
    Reset { key: String },
}

pub(crate) fn run(
    command: SettingsCommand,
    client: Result<Client, ErrorBody>,
    mode: Mode,
) -> ExitCode {
    let c = match client {
        Ok(client) => client,
        Err(err) => return fail(mode, err),
    };
    let set = |key: &str, value: Option<String>| {
        c.call(
            &routes::SETTING_UPDATE,
            &[key],
            &[],
            Some(&SetSetting { value }),
        )
    };
    match command {
        SettingsCommand::List => finish(mode, c.call(&routes::SETTINGS, &[], &[], None)),
        SettingsCommand::Get { key } => finish(mode, c.call(&routes::SETTING, &[&key], &[], None)),
        SettingsCommand::Set { key, value } => finish(mode, set(&key, Some(value))),
        SettingsCommand::Reset { key } => finish(mode, set(&key, None)),
    }
}
