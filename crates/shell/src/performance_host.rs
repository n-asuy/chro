//! What the performance harness asks of its host: the run's settings, a
//! high-resolution clock, CPU probes and where markers and reports go. A
//! host that runs no performance scenarios provides none.

use std::{collections::BTreeMap, path::Path};

use ui_core::host::{traffic::RouteTraffic, Tick};

pub trait PerformanceHost {
    /// A setting of the run (`CHRO_PERF_*`), `None` when unset.
    fn setting(&self, name: &str) -> Option<String>;

    /// Whether a setting is switched on: set to anything but an empty
    /// value, `0`, `false`, `no` or `off`.
    fn flag(&self, name: &str) -> bool {
        self.setting(name).is_some_and(|value| {
            !matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "" | "0" | "false" | "no" | "off"
            )
        })
    }

    fn now(&self) -> Tick;

    /// CPU time of the calling (UI) thread.
    fn thread_cpu_seconds(&self) -> Option<f64>;

    /// CPU time across this process's threads.
    fn process_cpu_seconds(&self) -> Option<f64>;

    fn process_id(&self) -> u32;

    /// Replaces the file at `path` with `contents` in one step.
    fn write(&self, path: &Path, contents: &str) -> Result<(), String>;

    fn exists(&self, path: &Path) -> bool;

    /// Feed connections per route since the process started. A host whose
    /// transport does not meter its feeds reports none.
    fn stream_traffic(&self) -> BTreeMap<String, RouteTraffic> {
        BTreeMap::new()
    }

    /// The app's other always-present window whose frames a scenario also
    /// counts (the edge), while it is open.
    fn auxiliary_window(&self) -> Option<gpui::AnyWindowHandle>;

    /// Adds what the window system reports about `window` to a report's
    /// window `metadata`: its native id, key state and the screen's maximum
    /// frame rate, where the platform has them.
    fn describe_window(&self, window: &gpui::Window, metadata: &mut serde_json::Value);

    /// Deactivates the app, for a scenario measured in the background.
    fn deactivate_app(&self);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Settings(&'static [(&'static str, &'static str)]);

    impl PerformanceHost for Settings {
        fn setting(&self, name: &str) -> Option<String> {
            self.0
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        }
        fn now(&self) -> Tick {
            Tick(0)
        }
        fn thread_cpu_seconds(&self) -> Option<f64> {
            None
        }
        fn auxiliary_window(&self) -> Option<gpui::AnyWindowHandle> {
            None
        }
        fn describe_window(&self, _: &gpui::Window, _: &mut serde_json::Value) {}
        fn deactivate_app(&self) {}
        fn process_cpu_seconds(&self) -> Option<f64> {
            None
        }
        fn process_id(&self) -> u32 {
            0
        }
        fn write(&self, _path: &Path, _contents: &str) -> Result<(), String> {
            Ok(())
        }
        fn exists(&self, _path: &Path) -> bool {
            false
        }
    }

    #[test]
    fn a_flag_is_on_unless_unset_empty_or_spelled_off() {
        let host = Settings(&[("ON", "1"), ("YES", "true"), ("OFF", "off"), ("EMPTY", " ")]);
        assert!(host.flag("ON") && host.flag("YES"));
        assert!(!host.flag("OFF") && !host.flag("EMPTY") && !host.flag("UNSET"));
    }
}
