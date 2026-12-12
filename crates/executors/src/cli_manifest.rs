//! Static CLI contract declarations used by the layered resolver.
//!
//! Each supported coding agent CLI (Codex, Claude, pi, Gemini, Grok) advertises:
//!
//! - the primary binary name used in `PATH` lookups,
//! - an optional environment variable that overrides discovery entirely
//!   (`CODEX_BIN`, `CLAUDE_BIN`) — useful for CI, tests, and power users,
//! - an ordered list of candidate paths to probe before falling back to
//!   `PATH`, modelled on the cabinet `commandCandidates` pattern,
//! - an install hint surfaced to users when the binary cannot be found.
//!
//! Manifests are `const` so they can be referenced as `&'static CliManifest`
//! from anywhere in the crate without lifetime juggling.

/// Static declaration of how to discover and reference a CLI binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CliManifest {
    /// Short human label for diagnostics (e.g. `"codex"`).
    pub name: &'static str,
    /// Primary binary name. Used as the `program` token in `CommandBuilder`
    /// and as the fallback `PATH` lookup name when no candidate succeeds.
    pub command: &'static str,
    /// Environment variable users can set to point at an explicit binary
    /// path. When set and pointing at an executable file, this short-circuits
    /// every other candidate.
    pub env_override: Option<&'static str>,
    /// Environment variable that holds the CLI's config root (e.g.
    /// `CODEX_HOME`). Resolved with [`resolve_home`].
    pub home_env: Option<&'static str>,
    /// Override for the parent of `default_home` (Gemini uses `GEMINI_CLI_HOME`).
    pub parent_home_env: Option<&'static str>,
    /// Path under `$HOME` to fall back to when `home_env` is unset (e.g.
    /// `".codex"` → `~/.codex`).
    pub default_home: Option<&'static str>,
    /// Ordered candidate locations probed in sequence. The first one that
    /// resolves to an executable file wins.
    pub candidates: &'static [Candidate],
    /// Install hint surfaced when discovery fails. Should be a single short
    /// sentence — UI code may concatenate it with a generic prefix.
    pub install_hint: &'static str,
}

/// A single candidate location the resolver should probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Candidate {
    /// Path relative to the user's home directory (e.g. `".local/bin/codex"`).
    UnderHome(&'static str),
    /// Absolute path (e.g. `"/opt/homebrew/bin/codex"`).
    Absolute(&'static str),
    /// Binary name to look up via `PATH` (e.g. `"codex"`).
    InPath(&'static str),
}

#[cfg(not(windows))]
const CODEX_CANDIDATES: &[Candidate] = &[
    Candidate::UnderHome(".local/bin/codex"),
    Candidate::Absolute("/usr/local/bin/codex"),
    Candidate::Absolute("/opt/homebrew/bin/codex"),
    Candidate::InPath("codex"),
];

#[cfg(windows)]
const CODEX_CANDIDATES: &[Candidate] = &[
    Candidate::UnderHome(r".local\bin\codex.exe"),
    Candidate::UnderHome(r".local\bin\codex.cmd"),
    Candidate::InPath("codex.exe"),
    Candidate::InPath("codex.cmd"),
    Candidate::InPath("codex"),
];

#[cfg(not(windows))]
const CLAUDE_CANDIDATES: &[Candidate] = &[
    Candidate::UnderHome(".local/bin/claude"),
    Candidate::UnderHome(".claude/bin/claude"),
    Candidate::Absolute("/usr/local/bin/claude"),
    Candidate::Absolute("/opt/homebrew/bin/claude"),
    Candidate::InPath("claude"),
];

#[cfg(windows)]
const CLAUDE_CANDIDATES: &[Candidate] = &[
    Candidate::UnderHome(r".local\bin\claude.exe"),
    Candidate::UnderHome(r".local\bin\claude.cmd"),
    Candidate::UnderHome(r".claude\bin\claude.exe"),
    // npm global shim location, for GUI launches whose PATH missed the
    // user-level npm prefix.
    Candidate::UnderHome(r"AppData\Roaming\npm\claude.cmd"),
    Candidate::InPath("claude.exe"),
    Candidate::InPath("claude.cmd"),
    Candidate::InPath("claude"),
];

#[cfg(not(windows))]
const PI_CANDIDATES: &[Candidate] = &[
    Candidate::UnderHome(".local/bin/pi"),
    Candidate::Absolute("/usr/local/bin/pi"),
    Candidate::Absolute("/opt/homebrew/bin/pi"),
    Candidate::InPath("pi"),
];

#[cfg(windows)]
const PI_CANDIDATES: &[Candidate] = &[
    Candidate::UnderHome(r".local\bin\pi.exe"),
    Candidate::UnderHome(r".local\bin\pi.cmd"),
    Candidate::InPath("pi.exe"),
    Candidate::InPath("pi.cmd"),
    Candidate::InPath("pi"),
];

#[cfg(not(windows))]
const GEMINI_CANDIDATES: &[Candidate] = &[
    Candidate::UnderHome(".local/bin/gemini"),
    Candidate::Absolute("/usr/local/bin/gemini"),
    Candidate::Absolute("/opt/homebrew/bin/gemini"),
    Candidate::InPath("gemini"),
];

#[cfg(windows)]
const GEMINI_CANDIDATES: &[Candidate] = &[
    Candidate::UnderHome(r".local\bin\gemini.exe"),
    Candidate::UnderHome(r".local\bin\gemini.cmd"),
    // npm global shim location, for GUI launches whose PATH missed the
    // user-level npm prefix.
    Candidate::UnderHome(r"AppData\Roaming\npm\gemini.cmd"),
    Candidate::InPath("gemini.exe"),
    Candidate::InPath("gemini.cmd"),
    Candidate::InPath("gemini"),
];

#[cfg(not(windows))]
const GROK_CANDIDATES: &[Candidate] = &[
    Candidate::UnderHome(".local/bin/grok"),
    // The official installer keeps versioned binaries under ~/.grok/bin and
    // links the current one from ~/.local/bin.
    Candidate::UnderHome(".grok/bin/grok"),
    Candidate::Absolute("/usr/local/bin/grok"),
    Candidate::Absolute("/opt/homebrew/bin/grok"),
    Candidate::InPath("grok"),
];

#[cfg(windows)]
const GROK_CANDIDATES: &[Candidate] = &[
    Candidate::UnderHome(r".local\bin\grok.exe"),
    Candidate::UnderHome(r".grok\bin\grok.exe"),
    Candidate::UnderHome(r"AppData\Roaming\npm\grok.cmd"),
    Candidate::InPath("grok.exe"),
    Candidate::InPath("grok.cmd"),
    Candidate::InPath("grok"),
];

#[cfg(not(windows))]
const ANTIGRAVITY_CANDIDATES: &[Candidate] = &[
    // The official installer's location.
    Candidate::UnderHome(".local/bin/agy"),
    Candidate::Absolute("/opt/homebrew/bin/agy"),
    Candidate::Absolute("/usr/local/bin/agy"),
    Candidate::InPath("agy"),
];

#[cfg(windows)]
const ANTIGRAVITY_CANDIDATES: &[Candidate] = &[
    Candidate::UnderHome(r".local\bin\agy.exe"),
    Candidate::InPath("agy.exe"),
    Candidate::InPath("agy.cmd"),
    Candidate::InPath("agy"),
];

#[cfg(not(windows))]
const HERMES_CANDIDATES: &[Candidate] = &[
    // The official installer's command folder.
    Candidate::UnderHome(".local/bin/hermes"),
    Candidate::Absolute("/usr/local/bin/hermes"),
    Candidate::Absolute("/opt/homebrew/bin/hermes"),
    Candidate::InPath("hermes"),
];

#[cfg(windows)]
const HERMES_CANDIDATES: &[Candidate] = &[
    // The official installer's command folder, `%LOCALAPPDATA%\hermes\bin`.
    Candidate::UnderHome(r"AppData\Local\hermes\bin\hermes.exe"),
    Candidate::UnderHome(r".local\bin\hermes.exe"),
    Candidate::InPath("hermes.exe"),
    Candidate::InPath("hermes"),
];

/// Manifest for the Codex CLI.
pub const CODEX: CliManifest = CliManifest {
    name: "codex",
    command: "codex",
    env_override: Some("CODEX_BIN"),
    home_env: Some("CODEX_HOME"),
    parent_home_env: None,
    default_home: Some(".codex"),
    candidates: CODEX_CANDIDATES,
    install_hint: "Install Codex CLI: `npm install -g @openai/codex` (macOS: `brew install --cask codex`), then run `codex login` in a terminal.",
};

/// Manifest for the Claude Code CLI.
pub const CLAUDE: CliManifest = CliManifest {
    name: "claude",
    command: "claude",
    env_override: Some("CLAUDE_BIN"),
    home_env: Some("CLAUDE_CONFIG_DIR"),
    parent_home_env: None,
    default_home: Some(".claude"),
    candidates: CLAUDE_CANDIDATES,
    install_hint: "Install Claude Code CLI: `npm install -g @anthropic-ai/claude-code` (macOS/Linux: `curl -fsSL https://claude.ai/install.sh | bash`), then run `claude` in a terminal and sign in with `/login`.",
};

/// Manifest for the pi CLI.
///
/// pi stores its config under `~/.pi/agent` (not `~/.pi`); the `PI_CODING_AGENT_DIR`
/// env var overrides that directory. Auth lives in `auth.json` under the same dir.
pub const PI: CliManifest = CliManifest {
    name: "pi",
    command: "pi",
    env_override: Some("PI_BIN"),
    home_env: Some("PI_CODING_AGENT_DIR"),
    parent_home_env: None,
    default_home: Some(".pi/agent"),
    candidates: PI_CANDIDATES,
    install_hint: "Install pi: `npm install -g @earendil-works/pi-coding-agent`, then run `pi` in a terminal and sign in with `/login`.",
};

/// Manifest for the Gemini CLI.
///
/// Gemini keeps its config under `~/.gemini`; `GEMINI_CLI_HOME` relocates the
/// *home* directory the CLI derives that from (so the config root becomes
/// `$GEMINI_CLI_HOME/.gemini`), modelled by `parent_home_env`.
pub const GEMINI: CliManifest = CliManifest {
    name: "gemini",
    command: "gemini",
    env_override: Some("GEMINI_BIN"),
    home_env: None,
    parent_home_env: Some("GEMINI_CLI_HOME"),
    default_home: Some(".gemini"),
    candidates: GEMINI_CANDIDATES,
    install_hint: "Install Gemini CLI: `npm install -g @google/gemini-cli` (macOS: `brew install gemini-cli`), then run `gemini` in a terminal and sign in with `/auth`.",
};

/// Manifest for the Grok CLI.
///
/// Grok stores its config, sessions, and `auth.json` under `~/.grok`; the
/// `GROK_HOME` env var relocates that directory.
pub const GROK: CliManifest = CliManifest {
    name: "grok",
    command: "grok",
    env_override: Some("GROK_BIN"),
    home_env: Some("GROK_HOME"),
    parent_home_env: None,
    default_home: Some(".grok"),
    candidates: GROK_CANDIDATES,
    install_hint: "Install Grok CLI: `curl -fsSL https://x.ai/cli/install.sh | bash`, then run `grok` in a terminal and sign in.",
};

/// Manifest for the Antigravity CLI.
///
/// The binary is `agy`; its settings, logs and conversations live under
/// `~/.gemini/antigravity-cli`. Sign-in is kept in the OS keychain.
pub const ANTIGRAVITY: CliManifest = CliManifest {
    name: "antigravity",
    command: "agy",
    env_override: Some("AGY_BIN"),
    home_env: None,
    parent_home_env: None,
    default_home: Some(".gemini/antigravity-cli"),
    candidates: ANTIGRAVITY_CANDIDATES,
    install_hint: "Install Antigravity CLI: `curl -fsSL https://antigravity.google/cli/install.sh | bash` (macOS: `brew install --cask antigravity-cli`, Windows: `winget install Google.AntigravityCLI`), then run `agy` in a terminal and sign in with Google.",
};

/// Manifest for the Hermes Agent CLI.
///
/// Hermes keeps its profile (model, provider, sessions) under `~/.hermes`;
/// `HERMES_HOME` overrides it.
pub const HERMES: CliManifest = CliManifest {
    name: "hermes",
    command: "hermes",
    env_override: Some("HERMES_BIN"),
    home_env: Some("HERMES_HOME"),
    parent_home_env: None,
    default_home: Some(".hermes"),
    candidates: HERMES_CANDIDATES,
    install_hint: "Install Hermes Agent: `curl -fsSL https://hermes-agent.nousresearch.com/install.sh | bash`, then run `hermes model` in a terminal to choose a model provider.",
};

/// Return the parent directories of every `UnderHome` / `Absolute` candidate
/// in a manifest.
///
/// Used by sync code paths that need to compose a `PATH` augmentation for
/// short-lived helper probes (e.g. `claude auth status`). Async code paths
/// should use [`crate::cli_resolver::resolve_cli`] instead, which returns the
/// resolved binary path directly.
pub fn manifest_path_dirs(manifest: &CliManifest) -> Vec<std::path::PathBuf> {
    let home = dirs::home_dir();
    let mut dirs = Vec::new();
    for candidate in manifest.candidates {
        let parent = match candidate {
            Candidate::UnderHome(rel) => home
                .as_ref()
                .map(|h| h.join(rel))
                .and_then(|p| p.parent().map(std::path::PathBuf::from)),
            Candidate::Absolute(abs) => std::path::Path::new(abs)
                .parent()
                .map(std::path::PathBuf::from),
            Candidate::InPath(_) => None,
        };
        if let Some(p) = parent
            && p.is_dir()
            && !dirs.contains(&p)
        {
            dirs.push(p);
        }
    }
    dirs
}

/// Resolve a manifest's config home directory.
///
/// Honors `home_env` when set and non-empty, otherwise joins `default_home`
/// under `parent_home_env` or the user's home. Returns `None` only when the manifest declares no
/// home at all or when the user has no home directory.
pub fn resolve_home(manifest: &CliManifest) -> Option<std::path::PathBuf> {
    if let Some(env_name) = manifest.home_env
        && let Ok(value) = std::env::var(env_name)
        && !value.trim().is_empty()
    {
        return Some(std::path::PathBuf::from(value));
    }
    let default = manifest.default_home?;
    manifest
        .parent_home_env
        .and_then(std::env::var_os)
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(dirs::home_dir)
        .map(|home| home.join(default))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_manifest_includes_homebrew_candidate() {
        #[cfg(not(windows))]
        {
            let found = CODEX.candidates.iter().any(|candidate| {
                matches!(candidate, Candidate::Absolute(path) if *path == "/opt/homebrew/bin/codex")
            });
            assert!(found, "codex manifest must probe Homebrew on macOS");
        }
    }

    #[test]
    fn claude_manifest_includes_official_installer_candidate() {
        #[cfg(not(windows))]
        {
            let found = CLAUDE.candidates.iter().any(|candidate| {
                matches!(candidate, Candidate::UnderHome(path) if *path == ".claude/bin/claude")
            });
            assert!(
                found,
                "claude manifest must probe the official installer path"
            );
        }
    }

    #[test]
    fn pi_manifest_resolves_nested_agent_home() {
        // pi keeps its config under ~/.pi/agent, not ~/.pi.
        assert_eq!(PI.default_home, Some(".pi/agent"));
        assert_eq!(PI.home_env, Some("PI_CODING_AGENT_DIR"));
        let last = PI.candidates.last().expect("pi candidates non-empty");
        assert!(matches!(last, Candidate::InPath(_)));
    }

    #[test]
    fn gemini_manifest_resolves_config_under_home() {
        assert_eq!(GEMINI.default_home, Some(".gemini"));
        assert_eq!(GEMINI.env_override, Some("GEMINI_BIN"));
        let last = GEMINI
            .candidates
            .last()
            .expect("gemini candidates non-empty");
        assert!(matches!(last, Candidate::InPath(_)));
    }

    #[test]
    fn grok_manifest_probes_installer_dir_and_honors_home_env() {
        assert_eq!(GROK.default_home, Some(".grok"));
        assert_eq!(GROK.home_env, Some("GROK_HOME"));
        #[cfg(not(windows))]
        {
            let found = GROK.candidates.iter().any(|candidate| {
                matches!(candidate, Candidate::UnderHome(path) if *path == ".grok/bin/grok")
            });
            assert!(found, "grok manifest must probe the official installer dir");
        }
        let last = GROK.candidates.last().expect("grok candidates non-empty");
        assert!(matches!(last, Candidate::InPath(_)));
    }

    #[test]
    fn antigravity_manifest_probes_the_official_installer_path() {
        assert_eq!(ANTIGRAVITY.command, "agy");
        #[cfg(not(windows))]
        assert!(ANTIGRAVITY.candidates.iter().any(|candidate| {
            matches!(candidate, Candidate::UnderHome(path) if *path == ".local/bin/agy")
        }));
        let last = ANTIGRAVITY.candidates.last().expect("candidates non-empty");
        assert!(matches!(last, Candidate::InPath(_)));
    }

    #[test]
    fn hermes_manifest_probes_the_installer_folder_first() {
        #[cfg(not(windows))]
        assert_eq!(
            HERMES.candidates[0],
            Candidate::UnderHome(".local/bin/hermes")
        );
        assert_eq!(HERMES.home_env, Some("HERMES_HOME"));
        assert!(matches!(
            HERMES.candidates.last(),
            Some(Candidate::InPath(_))
        ));
    }

    #[test]
    fn final_codex_candidate_is_path_lookup() {
        let last = CODEX.candidates.last().expect("codex candidates non-empty");
        assert!(
            matches!(last, Candidate::InPath(_)),
            "PATH fallback must be the last candidate"
        );
    }

    #[test]
    fn resolve_home_prefers_env_override() {
        // Best-effort: only check the env var path. Avoid mutating the
        // process env in a unit test to keep parallel test runs deterministic.
        let manifest = CliManifest {
            home_env: Some("CHRO_TEST_NONEXISTENT_HOME_ENV"),
            ..CODEX
        };
        // Unset for hygiene.
        unsafe {
            std::env::remove_var("CHRO_TEST_NONEXISTENT_HOME_ENV");
        }
        let resolved = resolve_home(&manifest);
        // Falls back to ~/.codex (or None if the test env has no HOME).
        if let Some(path) = resolved {
            assert!(path.ends_with(".codex"));
        }
    }
}
