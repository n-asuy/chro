//! Screen-reader controls for native voice input.
use super::*;
use crate::accessibility::{LogicalRect, NodeState};
use crate::dictation_flow::Phase;

impl ChroShell {
    pub(super) fn append_voice_controls_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        tab: TabId,
        origin: (f64, f64),
        cx: &App,
    ) -> bool {
        let (x, y) = origin;
        if !self.voice_supported() {
            return false;
        }
        if self.dictation.flow.target == Some(tab) {
            tree.add_button(
                parent,
                format!("{key}.dictation.cancel"),
                self.voice_text("Cancel dictation", "音声入力をキャンセル"),
                LogicalRect::new(x + 240., y + 38., 32., 32.),
                "dictation.cancel",
                NodeState::default(),
            );
            tree.add_button(
                parent,
                format!("{key}.dictation.finish"),
                self.voice_text("Finish dictation", "音声入力を完了"),
                LogicalRect::new(x + 276., y + 38., 32., 32.),
                "dictation.finish",
                NodeState {
                    disabled: self.dictation.flow.phase != Phase::Recording,
                    busy: self.dictation.flow.phase != Phase::Recording,
                    ..NodeState::default()
                },
            );
            return true;
        }
        tree.add_button(
            parent,
            format!("{key}.dictation.start"),
            self.voice_text("Dictate · Shift Command D", "音声入力 · Shift Command D"),
            LogicalRect::new(x + 240., y + 38., 32., 32.),
            format!("dictation.start:{tab}"),
            NodeState {
                disabled: !self.composer_destination_available(tab, cx),
                ..NodeState::default()
            },
        );
        false
    }

    pub(super) fn append_voice_settings_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        bounds: LogicalRect,
    ) {
        if !self.voice_supported() {
            return;
        }
        self.append_painted_accessibility(tree, parent, "dictation");
        let draft = self.dictation.connection.as_ref().map(|form| &form.draft);
        if draft.is_some_and(|d| {
            d.remote
                && d.saved.env_override_url.is_none()
                && !matches!(d.status, crate::dictation_control::Status::Saving)
        }) {
            for (id, _, rect) in self.painted_accessibility.in_scope("dictation.password") {
                tree.add_password_input(
                    parent,
                    format!("{key}.{id}"),
                    self.voice_text("API key (optional)", "シークレット（任意）"),
                    rect,
                    painted::control(&id),
                    false,
                );
            }
        }
        if !draft.is_some_and(|d| d.remote) {
            tree.add_button(
                parent,
                format!("{key}.dictation.model"),
                self.voice_text("Dictation model", "音声認識モデル"),
                LogicalRect::new(bounds.x, bounds.y, bounds.width, 36.),
                "dictation.model",
                NodeState::default(),
            );
        }
        let selected = self
            .draft_ui_state
            .get("chro:dictation-language")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        for (i, (code, name)) in std::iter::once((
            String::new(),
            self.voice_text("Automatic", "自動").to_owned(),
        ))
        .chain(self.dictation_languages())
        .enumerate()
        {
            tree.add_button(
                parent,
                format!("{key}.dictation.language.{code}"),
                name,
                LogicalRect::new(bounds.x, bounds.y + 40. + i as f64 * 28., bounds.width, 26.),
                format!("dictation.language:{code}"),
                NodeState {
                    selected: selected == code,
                    ..NodeState::default()
                },
            );
        }
    }
}
