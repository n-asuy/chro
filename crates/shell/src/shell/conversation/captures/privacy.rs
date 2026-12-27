//! Persist only opaque display keys. A replay after unloading a tab or
//! restarting a window must not resurrect a capture from a manual interval.
use super::*;
use crate::stored_document::StoredDocument;
use serde::{Deserialize, Serialize};

const KEY: &str = "browserCapturePrivacy";

#[derive(Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Guard {
    pub(super) paused: bool,
    pub(super) excluded: HashSet<String>,
    before_pause: HashSet<String>,
}

impl Guard {
    pub(super) fn pause(&mut self, steps: &[Step]) {
        self.paused = true;
        self.before_pause = steps.iter().map(|s| s.key.clone()).collect();
    }
    pub(super) fn resume(&mut self) {
        self.paused = false;
        self.before_pause.clear()
    }
    pub(super) fn filter(&mut self, entries: &mut Arc<Vec<DisplayEntry>>, before: &[DisplayEntry]) {
        if self.paused {
            let previous: HashMap<_, _> = before.iter().map(|entry| (&entry.key, entry)).collect();
            for entry in entries.iter().filter(|e| is_browser(e)) {
                if !self.before_pause.contains(&entry.key)
                    || previous
                        .get(&entry.key)
                        .is_some_and(|old| old.kind != entry.kind)
                {
                    self.excluded.insert(entry.key.clone());
                }
            }
        }
        if !self.excluded.is_empty() && entries.iter().any(|e| self.excluded.contains(&e.key)) {
            Arc::make_mut(entries).retain(|e| !self.excluded.contains(&e.key));
        }
    }
}

impl Journal {
    pub(in crate::shell::conversation) fn privacy_state(&self) -> (bool, usize) {
        (self.guard.paused, self.guard.excluded.len())
    }
}

type Settings = StoredDocument<::settings::AppSettings>;

pub(in crate::shell) struct CapturePrivacy {
    tasks: HashMap<TaskId, Guard>,
    settings: Settings,
}
impl gpui::Global for CapturePrivacy {}

impl CapturePrivacy {
    pub(in crate::shell) fn install(cx: &mut App, settings: Settings) -> Settings {
        if let Some(shared) = cx.try_global::<Self>() {
            return shared.settings.clone();
        }
        let tasks = settings
            .read(|s| {
                s.extra
                    .get(KEY)
                    .and_then(|value| serde_json::from_value(value.clone()).ok())
            })
            .unwrap_or_default();
        cx.set_global(Self {
            tasks,
            settings: settings.clone(),
        });
        settings
    }
}

impl ConversationModel {
    pub(in crate::shell) fn restore_guards<'a>(
        &mut self,
        tasks: impl Iterator<Item = &'a TaskId>,
        cx: &App,
    ) {
        let guards = &cx.global::<CapturePrivacy>().tasks;
        for task in tasks {
            if let Some(guard) = guards.get(task) {
                self.journals
                    .entry(*task)
                    .or_default()
                    .guard
                    .clone_from(guard);
            }
        }
    }
}

impl ChroShell {
    pub(in crate::shell) fn manual_control(&self, task: TaskId, cx: &App) -> bool {
        self.conversation_model
            .read(cx)
            .journals
            .get(&task)
            .is_some_and(|j| j.guard.paused)
    }

    pub(in crate::shell) fn publish_capture_privacy(&self, task: TaskId, cx: &mut App) {
        let guard = self.conversation_model.read(cx).journals[&task]
            .guard
            .clone();
        let shared = cx.global_mut::<CapturePrivacy>();
        if guard == Guard::default() {
            shared.tasks.remove(&task);
        } else {
            shared.tasks.insert(task, guard);
        }
        shared.settings.update(|settings| {
            if shared.tasks.is_empty() {
                settings.extra.remove(KEY);
            } else {
                settings
                    .extra
                    .insert(KEY.into(), serde_json::json!(shared.tasks));
            }
        });
    }

    pub(in crate::shell) fn sync_capture_privacy(&mut self, cx: &mut Context<Self>) {
        self.conversation_model.update(cx, |model, cx| {
            let guards = &cx.global::<CapturePrivacy>().tasks;
            let mut refresh = Vec::new();
            for (task, journal) in &mut model.journals {
                let guard = guards.get(task).cloned().unwrap_or_default();
                if journal.guard != guard {
                    journal.guard = guard;
                    refresh.push(*task);
                }
            }
            if !refresh.is_empty() {
                let entries = refresh
                    .iter()
                    .map(|task| (*task, model.snapshot(Some(*task))))
                    .collect();
                model.apply_feed(entries, HashMap::new());
            }
        });
        cx.notify();
    }
}
