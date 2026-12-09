//! Optional wall-time attribution on the production input path.
use std::{sync::OnceLock, time::Instant};

pub(super) struct Profile {
    name: &'static str,
    last: Option<Instant>,
}
impl Profile {
    pub fn new(name: &'static str) -> Self {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        let enabled = *ENABLED.get_or_init(|| std::env::var_os("CHRO_EDITOR_PROFILE").is_some());
        Self {
            name,
            last: enabled.then(Instant::now),
        }
    }
    pub fn step(&mut self, stage: &str) {
        if let Some(last) = self.last.as_mut() {
            let now = Instant::now();
            eprintln!(
                "editor_profile {} {} {:.6}",
                self.name,
                stage,
                now.duration_since(*last).as_secs_f64() * 1000.
            );
            *last = now;
        }
    }
}
