//! Provider registry and per-provider descriptors.
//!
//! Discovery filters agents against detected tool availability. Model catalogs
//! and defaults belong to the runtime integration, not the availability registry.

pub mod claude;
pub mod codex;
pub mod discovery;
pub mod gemini;
pub mod grok;
pub mod opencode;
pub mod pi;

use settings::ProviderKind;

/// Availability only. Model selection uses the shared runtime catalog and an
/// absent override delegates to the CLI's configured default.
#[derive(Debug, Clone)]
pub struct ProviderDescriptor {
    pub kind: ProviderKind,
}

impl ProviderDescriptor {
    pub fn new(kind: ProviderKind) -> Self {
        Self { kind }
    }
}

/// The providers available in this environment (detected on `PATH`).
#[derive(Debug, Clone, Default)]
pub struct ProviderRegistry {
    pub available: Vec<ProviderDescriptor>,
}

impl ProviderRegistry {
    pub fn descriptor(&self, kind: ProviderKind) -> Option<&ProviderDescriptor> {
        self.available.iter().find(|d| d.kind == kind)
    }

    pub fn is_empty(&self) -> bool {
        self.available.is_empty()
    }
}
