//! Agent-tool / provider detection, cached so the chat provider registry can be
//! built without re-probing the filesystem on every render.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The coding-agent providers the app knows how to drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Codex,
    Claude,
    Grok,
    OpenCode,
    Pi,
    Gemini,
}

impl ProviderKind {
    pub const ALL: [ProviderKind; 6] = [
        ProviderKind::Codex,
        ProviderKind::Claude,
        ProviderKind::Grok,
        ProviderKind::OpenCode,
        ProviderKind::Pi,
        ProviderKind::Gemini,
    ];

    /// The executable looked up on `PATH` when detecting availability.
    pub fn binary(self) -> &'static str {
        match self {
            ProviderKind::Codex => "codex",
            ProviderKind::Claude => "claude",
            ProviderKind::Grok => "grok",
            ProviderKind::OpenCode => "opencode",
            ProviderKind::Pi => "pi",
            ProviderKind::Gemini => "gemini",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ProviderKind::Codex => "Codex",
            ProviderKind::Claude => "Claude Code",
            ProviderKind::Grok => "Grok",
            ProviderKind::OpenCode => "OpenCode",
            ProviderKind::Pi => "Pi",
            ProviderKind::Gemini => "Gemini CLI",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolStatus {
    Available {
        path: PathBuf,
    },
    NotFound,
    #[default]
    Unknown,
}

/// Per-provider detection result, populated off the critical path.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolStatusCache {
    pub by_provider: BTreeMap<ProviderKind, ToolStatus>,
}

impl ToolStatusCache {
    /// Probe `PATH` for each known provider binary. Cheap (a handful of stats),
    /// but still kept off the first-window path by convention. Native only:
    /// portable hosts inject the status the backend reports.
    #[cfg(feature = "native")]
    pub fn detect() -> Self {
        let mut by_provider = BTreeMap::new();
        for provider in ProviderKind::ALL {
            by_provider.insert(provider, locate(provider.binary()));
        }
        Self { by_provider }
    }

    pub fn status(&self, provider: ProviderKind) -> ToolStatus {
        self.by_provider
            .get(&provider)
            .cloned()
            .unwrap_or(ToolStatus::Unknown)
    }

    pub fn is_available(&self, provider: ProviderKind) -> bool {
        matches!(self.status(provider), ToolStatus::Available { .. })
    }
}

/// Resolve a binary on `PATH` without spawning it.
#[cfg(feature = "native")]
fn locate(binary: &str) -> ToolStatus {
    let Some(path) = std::env::var_os("PATH") else {
        return ToolStatus::Unknown;
    };
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return ToolStatus::Available { path: candidate };
        }
    }
    ToolStatus::NotFound
}
