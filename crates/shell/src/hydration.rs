//! The shell's hydration state. The window renders a professional shell at
//! `ShellOnly`; background services advance it as data arrives.

// The full state set from the reconstructed design. The current startup goes
// ShellOnly -> Ready directly; the intermediate states are constructed once the
// async DB/metadata hydration reports progress back to the shell.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HydrationState {
    ShellOnly,
    LoadingMetadata,
    MetadataReady,
    Ready,
    Degraded(String),
}

impl HydrationState {
    // Used once the intermediate hydration states (loading/degraded) surface in
    // the UI; today the shell shows a ready/warming dot via `is_ready`.
    #[allow(dead_code)]
    pub fn label(&self) -> String {
        match self {
            HydrationState::ShellOnly => "starting…".into(),
            HydrationState::LoadingMetadata => "loading…".into(),
            HydrationState::MetadataReady => "almost ready…".into(),
            HydrationState::Ready => "ready".into(),
            HydrationState::Degraded(why) => format!("degraded: {why}"),
        }
    }

    // The shell drives ShellOnly -> Ready directly today; readiness is consumed
    // once intermediate hydration is surfaced (e.g. a status indicator).
    #[allow(dead_code)]
    pub fn is_ready(&self) -> bool {
        matches!(self, HydrationState::Ready)
    }
}
