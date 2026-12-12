//! `chro worktree ...`

use std::process::ExitCode;

use clap::Subcommand;
use server_contract::operator::{api::CleanWorktrees, routes, ErrorBody};

use super::{
    client::Client,
    output::{fail, finish, Mode},
};

#[derive(Subcommand, Debug)]
pub enum WorktreeCommand {
    /// List the worktrees chro made, newest first, and whether a session
    /// still works in each
    List {
        /// Measure each on disk (slow on large checkouts)
        #[arg(long)]
        sizes: bool,
    },
    /// Remove worktrees whose sessions have all ended; never one in use, nor
    /// one no session here knows (it may be another chro profile's)
    Clean {
        /// Worktrees to remove; without any, every one whose sessions ended
        paths: Vec<String>,
        /// Show what would be removed and the space it would free
        #[arg(long)]
        dry_run: bool,
    },
}

pub(crate) fn run(
    command: WorktreeCommand,
    client: Result<Client, ErrorBody>,
    mode: Mode,
) -> ExitCode {
    let c = match client {
        Ok(client) => client,
        Err(err) => return fail(mode, err),
    };
    match command {
        WorktreeCommand::List { sizes } => finish(
            mode,
            c.call(
                &routes::WORKTREES,
                &[],
                &[("sizes", sizes.to_string())],
                None,
            ),
        ),
        WorktreeCommand::Clean { paths, dry_run } => finish(
            mode,
            c.call(
                &routes::WORKTREES_CLEAN,
                &[],
                &[],
                Some(&CleanWorktrees { paths, dry_run }),
            ),
        ),
    }
}
