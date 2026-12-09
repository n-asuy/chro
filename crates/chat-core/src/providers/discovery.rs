//! Build the provider registry from detected tool availability.

use super::{claude, codex, gemini, grok, opencode, pi, ProviderRegistry};
use settings::{ProviderKind, ToolStatusCache};

/// Include only providers whose binary was detected on `PATH`. Runs off the
/// critical path, after tool detection has populated the cache.
pub fn registry(tools: &ToolStatusCache) -> ProviderRegistry {
    let mut available = Vec::new();
    for kind in ProviderKind::ALL {
        if !tools.is_available(kind) {
            continue;
        }
        available.push(match kind {
            ProviderKind::Codex => codex::descriptor(),
            ProviderKind::Claude => claude::descriptor(),
            ProviderKind::Grok => grok::descriptor(),
            ProviderKind::OpenCode => opencode::descriptor(),
            ProviderKind::Pi => pi::descriptor(),
            ProviderKind::Gemini => gemini::descriptor(),
        });
    }
    ProviderRegistry { available }
}

/// Registry of every known provider, ignoring detection — useful for UI that
/// wants to show unavailable providers as disabled.
pub fn registry_all() -> ProviderRegistry {
    ProviderRegistry {
        available: vec![
            codex::descriptor(),
            claude::descriptor(),
            grok::descriptor(),
            opencode::descriptor(),
            pi::descriptor(),
            gemini::descriptor(),
        ],
    }
}
