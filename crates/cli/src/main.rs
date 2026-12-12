//! The `chro` command line.
//!
//! The desktop bundle ships this next to the app and puts its directory on
//! the PATH of every agent it launches, so a running agent can call `chro` by
//! bare name. It is a second binary rather than a mode of the app because the
//! two differ by the entire GUI; both entry points call the same CLI library.

use std::process::ExitCode;

use clap::Parser;
use cli::args::TerminalCli;

fn main() -> ExitCode {
    let cli = match TerminalCli::try_parse() {
        Ok(cli) => cli,
        Err(err) => return cli::parse_failure(err),
    };
    match cli.command {
        Some(command) => cli::run(command, cli.global),
        None => cli::print_help::<TerminalCli>(),
    }
}
