use std::path::PathBuf;

use clap::Parser;
use cli::args::{Commands, GlobalArgs};

/// `chro-server`: the server the app runs as a sidecar, which also answers
/// every `chro` command so the npm package can ship a single binary.
#[derive(Parser, Debug)]
#[command(name = "chro-server", version, about = "Chro server and command line")]
pub struct Cli {
    #[command(flatten)]
    pub server: ServerArgs,

    #[command(flatten)]
    pub global: GlobalArgs,

    /// Without a command, run the server.
    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(clap::Args, Debug)]
pub struct ServerArgs {
    #[arg(long = "db-path")]
    pub db_path: Option<PathBuf>,
    #[arg(long, default_value = "127.0.0.1")]
    pub host: String,
    #[arg(long, default_value = "4300")]
    pub port: u16,
    /// Enable per-request latency logging to log/performance/
    #[arg(long)]
    pub perf: bool,
    /// Do not open a browser on startup
    #[arg(long)]
    pub no_open: bool,
    /// Serve paired phones on exactly this port (0: any free port) instead
    /// of 6768 and its fallbacks. Give a second server on the machine its own
    /// port so it never answers phones paired with the first one.
    #[arg(long = "mobile-port")]
    pub mobile_port: Option<u16>,
}
