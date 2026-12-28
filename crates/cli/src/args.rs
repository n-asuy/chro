use clap::{Parser, Subcommand};

/// `chro`: drive a running chro app or server from a terminal or from an
/// agent running inside a chro session.
///
/// The desktop app ships this next to itself and puts its directory on the
/// PATH of every agent it starts, so an agent can call `chro` by bare name.
#[derive(Parser, Debug)]
#[command(
    name = "chro",
    version,
    about = "Drive chro sessions from a terminal or from inside a session",
    after_help = "Inside a chro session, `self` names the session and `parent` the one that delegated it.\nOutput is JSON when stdout is not a terminal; `chro schema` lists every command and error code."
)]
pub struct TerminalCli {
    #[command(flatten)]
    pub global: GlobalArgs,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

/// Flags every command accepts.
#[derive(clap::Args, Debug, Clone, Default)]
pub struct GlobalArgs {
    /// Print the JSON envelope even on a terminal
    #[arg(long, global = true, conflicts_with = "human")]
    pub json: bool,
    /// Print for people even when stdout is not a terminal
    #[arg(long, global = true)]
    pub human: bool,
    /// Reuse the request id of an earlier attempt whose answer was lost, so a
    /// retried command does not act twice
    #[arg(long, global = true, value_name = "ID")]
    pub request_id: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Open the browser client using a one-time authentication handoff
    Web {
        /// Print the short-lived URL instead of opening a browser
        #[arg(long)]
        print_url: bool,
    },
    /// Show which chro server this command talks to and who it acts as
    Status,
    /// Inspect or stop the resident backend
    Backend {
        #[command(subcommand)]
        command: crate::BackendCommand,
    },
    /// Start the desktop app and wait until it accepts commands
    Open,
    /// Print every command, flag, selector, error code and exit code as JSON
    Schema,
    /// Repositories and folders sessions run in
    Project {
        #[command(subcommand)]
        command: crate::ProjectCommand,
    },
    /// Create, inspect, message, delegate and land sessions
    Session {
        #[command(subcommand)]
        command: crate::SessionCommand,
    },
    /// Answer tool calls and questions that sessions are waiting on
    Approval {
        #[command(subcommand)]
        command: crate::ApprovalCommand,
    },
    /// Schedule prompts that run as turns in a session
    Automation {
        #[command(subcommand)]
        command: crate::AutomationCommand,
    },
    /// The agents chro runs, their models, usage, and MCP servers
    Agent {
        #[command(subcommand)]
        command: crate::AgentCommand,
    },
    /// The app's settings by name
    Settings {
        #[command(subcommand)]
        command: crate::SettingsCommand,
    },
    /// The worktrees chro made for sessions
    Worktree {
        #[command(subcommand)]
        command: crate::WorktreeCommand,
    },
    /// Remote hosts sessions can be delegated to
    Host {
        #[command(subcommand)]
        command: crate::HostCommand,
    },
    /// Phones paired with this computer
    Device {
        #[command(subcommand)]
        command: crate::DeviceCommand,
    },
    /// Install the chro skill that teaches agents this command line
    Skill {
        #[command(subcommand)]
        command: crate::SkillCommand,
    },
    /// Read one desktop window's state through the app's local API
    Desktop {
        #[command(flatten)]
        selector: crate::DesktopSelector,
        #[command(subcommand)]
        command: crate::DesktopCommand,
    },
    /// Run chro on a machine managed by a control plane
    #[cfg(feature = "cloud")]
    Cloud {
        #[command(subcommand)]
        command: CloudCommand,
    },
}

/// Instance lifecycle, for a chro server run by a control plane instead of this
/// machine.
#[cfg(feature = "cloud")]
#[derive(Subcommand, Debug)]
pub enum CloudCommand {
    /// Sign in through the browser; the app token is saved in the OS keychain
    Login,
    /// Create or wake the instance belonging to a chro session
    Up { session_id: uuid::Uuid },
    /// Stop an instance, keeping its disk
    Down { instance_id: String },
    /// List the caller's instances
    Status,
    /// Destroy an instance and everything on it
    Destroy { instance_id: String },
}
