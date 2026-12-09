//! `chro agent ...`

use std::process::ExitCode;

use clap::Subcommand;
use server_contract::operator::{routes, ErrorBody};

use super::{
    client::Client,
    output::{fail, finish, Mode},
};

#[derive(Subcommand, Debug)]
pub enum AgentCommand {
    /// List the agents, whether each is installed, and the models and effort
    /// levels --model and --effort accept
    List {
        /// Ask Codex and Grok for their current catalogs instead of the
        /// cached ones
        #[arg(long)]
        refresh: bool,
    },
    /// The MCP servers an agent is configured with and whether they connect
    Mcp {
        /// claude, codex, pi, gemini, grok, antigravity, or hermes
        agent: String,
    },
}

pub(crate) fn run(
    command: AgentCommand,
    client: Result<Client, ErrorBody>,
    mode: Mode,
) -> ExitCode {
    let c = match client {
        Ok(client) => client,
        Err(err) => return fail(mode, err),
    };
    match command {
        AgentCommand::List { refresh } => finish(
            mode,
            c.call(
                &routes::AGENTS,
                &[],
                &[("refresh", refresh.to_string())],
                None,
            ),
        ),
        AgentCommand::Mcp { agent } => {
            finish(mode, c.call(&routes::AGENT_MCP, &[&agent], &[], None))
        }
    }
}
