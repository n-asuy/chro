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
    /// Folder for general-purpose chats. Without it, the user's own database
    /// keeps them in the documents folder and a `--db-path` database keeps
    /// them beside itself.
    #[arg(long = "chats-dir")]
    pub chats_dir: Option<PathBuf>,
}

impl ServerArgs {
    /// The chats folder this server uses; `None` means beside the database.
    /// `user_chats_dir` is the user's own profile folder, asked for only when
    /// this server opens the user's own database.
    pub fn chats_dir(&self, user_chats_dir: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
        match (&self.chats_dir, &self.db_path) {
            (Some(dir), _) => Some(dir.clone()),
            (None, None) => user_chats_dir(),
            (None, Some(_)) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> ServerArgs {
        Cli::parse_from(std::iter::once("chro-server").chain(args.iter().copied())).server
    }

    #[test]
    fn chats_follow_the_flag_then_the_users_database_then_the_database() {
        let documents = || Some(PathBuf::from("/Users/me/Documents/Chro"));
        assert_eq!(
            parse(&["--chats-dir", "/tmp/chats", "--db-path", "/tmp/db.sqlite"])
                .chats_dir(documents),
            Some(PathBuf::from("/tmp/chats"))
        );
        assert_eq!(parse(&[]).chats_dir(documents), documents());
        assert_eq!(
            parse(&["--db-path", "/tmp/db.sqlite"]).chats_dir(|| unreachable!()),
            None
        );
    }
}
