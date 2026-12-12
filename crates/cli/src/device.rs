//! `chro device ...`

use std::process::ExitCode;

use clap::Subcommand;
use server_contract::operator::{routes, ErrorBody};

use super::{
    client::Client,
    output::{fail, finish, Mode},
};

#[derive(Subcommand, Debug)]
pub enum DeviceCommand {
    /// List the phones paired with this computer
    List,
    /// Unpair a phone; its open connections end at once
    Revoke {
        /// Id, id prefix (3+ characters), or name
        device: String,
    },
}

pub(crate) fn run(
    command: DeviceCommand,
    client: Result<Client, ErrorBody>,
    mode: Mode,
) -> ExitCode {
    let c = match client {
        Ok(client) => client,
        Err(err) => return fail(mode, err),
    };
    match command {
        DeviceCommand::List => finish(mode, c.call(&routes::DEVICES, &[], &[], None)),
        DeviceCommand::Revoke { device } => {
            finish(mode, c.call(&routes::DEVICE_REVOKE, &[&device], &[], None))
        }
    }
}
