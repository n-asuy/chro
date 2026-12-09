use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{px, App, Window};

use ui_core::host::Tick;

use super::{reduced_motion, tailwind_ease_out};
use crate::shell::host::ShellHost;

pub struct RevealTracker<K> {
    visible: HashSet<K>,
    started: HashMap<K, Tick>,
    initialized: bool,
}

impl<K> Default for RevealTracker<K> {
    fn default() -> Self {
        Self {
            visible: HashSet::new(),
            started: HashMap::new(),
            initialized: false,
        }
    }
}

impl<K: Eq + Hash + Clone> RevealTracker<K> {
    pub fn sync(&mut self, keys: impl IntoIterator<Item = K>, now: Tick, animate_initial: bool) {
        let next: HashSet<_> = keys.into_iter().collect();
        self.started.retain(|key, at| {
            next.contains(key) && crate::motion::elapsed(now, *at) < Duration::from_millis(300)
        });
        if self.initialized || animate_initial {
            for key in next.difference(&self.visible) {
                self.started.insert(key.clone(), now);
            }
        }
        self.visible = next;
        self.initialized = true;
    }

    pub fn latest(&self, includes: impl Fn(&K) -> bool) -> Option<Tick> {
        self.started
            .iter()
            .filter(|(key, _)| includes(key))
            .map(|(_, at)| *at)
            .max()
    }
}

pub trait RevealExt: Styled + IntoElement + Sized + 'static {
    fn reveal_at(self, started: Option<Tick>, distance: f32, duration: Duration) -> Reveal<Self> {
        Reveal {
            element: self,
            started,
            distance,
            duration,
        }
    }
}
impl<E: Styled + IntoElement + 'static> RevealExt for E {}

#[derive(IntoElement)]
pub struct Reveal<E: Styled + IntoElement + 'static> {
    element: E,
    started: Option<Tick>,
    distance: f32,
    duration: Duration,
}

impl<E: Styled + IntoElement + 'static> RenderOnce for Reveal<E> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(started) = self.started.filter(|_| !reduced_motion()) else {
            return self.element.into_any_element();
        };
        let elapsed = crate::motion::elapsed(ShellHost::now(cx), started);
        let progress = elapsed.as_secs_f32() / self.duration.as_secs_f32();
        if progress < 1.0 {
            window.request_animation_frame();
        }
        let opacity = tailwind_ease_out(progress);
        self.element
            .relative()
            .top(px(-self.distance * (1.0 - opacity)))
            .opacity(opacity)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveals_follow_group_mounts_and_do_not_restart_when_children_change() {
        let now = Tick(1_000_000);
        let mut tracker = RevealTracker::default();
        tracker.sync(["project"], now, false);
        assert_eq!(tracker.latest(|_| true), None);
        tracker.sync(["project", "folder"], now, false);
        assert_eq!(tracker.latest(|key| *key == "folder"), Some(now));
        tracker.sync(
            ["project", "folder"],
            now.saturating_add(Duration::from_millis(100)),
            false,
        );
        assert_eq!(tracker.latest(|key| *key == "folder"), Some(now));
        tracker.sync(
            ["project"],
            now.saturating_add(Duration::from_millis(120)),
            false,
        );
        assert_eq!(tracker.latest(|_| true), None);
        let reopened = now.saturating_add(Duration::from_millis(150));
        tracker.sync(["project", "folder"], reopened, false);
        assert_eq!(tracker.latest(|key| *key == "folder"), Some(reopened));
        tracker.sync(
            ["project", "folder"],
            now.saturating_add(Duration::from_secs(1)),
            false,
        );
        assert_eq!(tracker.latest(|_| true), None);
    }
}
