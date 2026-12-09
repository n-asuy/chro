//! OpenCode availability descriptor. Models are owned by the runtime catalog.
use super::ProviderDescriptor;
use settings::ProviderKind;

pub fn descriptor() -> ProviderDescriptor {
    ProviderDescriptor::new(ProviderKind::OpenCode)
}
