//! One open text file (use-text-file-document.ts): loads it, saves edits 2 s
//! after the first unsaved edit, re-reads it when the checkout changes and
//! merges into unsaved text, and keeps the change base the gutter and Changes
//! compare with. The document and save rules are the desktop's (`editor_view`).
use crate::screens::dock::Panels;
use crate::services::checkout::CheckoutScope;
use crate::services::diff;
use crate::services::editor::TextFile;
use crate::shell::{FileLocation, Toast, DEFAULT_DURATION};
use domain_rules::line_diff::ChangeBase;
use editor_view::{AutosaveCoordinator, ExternalChange, SaveRequest, TextBuffer, TextSelection};
use gpui::{Context, Task};
use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// The editor's defaults (`EditorChoices`): font size kept on the phone,
/// line height shared with the desktop.
pub const DEFAULT_FONT_SIZE: f32 = 15.;
pub const DEFAULT_LINE_HEIGHT: f32 = 1.6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Loading,
    Ready,
    /// The server's text, shown in place of the editor.
    Failed(String),
}

/// The document and its save schedule, without any IO: the entity below
/// feeds it file reads, edits, clock ticks and write results.
pub struct DocumentState {
    pub buffer: TextBuffer,
    /// The text as last read from disk.
    pub disk: Option<String>,
    /// The revision of `disk` as the server named it; a save expects it.
    disk_revision: Option<String>,
    /// The server sent a preview of a file over 2 MiB: shown read-only, never saved.
    pub truncated: bool,
    pub size: u64,
    autosave: AutosaveCoordinator,
}

impl DocumentState {
    pub fn loaded(file: &TextFile) -> Self {
        Self {
            buffer: TextBuffer::new(&file.content, file.revision.clone()),
            disk: Some(file.content.clone()),
            disk_revision: file.revision.clone(),
            truncated: file.truncated,
            size: file.size,
            autosave: AutosaveCoordinator::default(),
        }
    }

    pub fn is_editable(&self) -> bool {
        !self.truncated
    }

    pub fn text(&self) -> String {
        self.buffer.content()
    }

    /// Replaces `range` (characters) with `text`; returns the save deadline
    /// when this edit scheduled the save.
    pub fn edit(&mut self, range: Range<usize>, text: &str, now_ms: u64) -> Option<u64> {
        if !self.is_editable() || self.buffer.replace_chars(range, text).is_err() {
            return None;
        }
        self.autosave.on_edit(now_ms)
    }

    pub fn select(&mut self, range: Range<usize>) {
        let _ = self.buffer.set_selection(TextSelection {
            anchor: range.start,
            head: range.end,
        });
    }

    pub fn undo(&mut self, redo: bool, now_ms: u64) -> Option<u64> {
        let changed = if redo {
            self.buffer.redo()
        } else {
            self.buffer.undo()
        };
        if changed {
            self.autosave.on_edit(now_ms)
        } else {
            None
        }
    }

    /// The save that is due at `now_ms`, if any.
    pub fn due(&mut self, now_ms: u64) -> Option<SaveRequest> {
        self.autosave.poll(now_ms, &self.buffer)
    }

    /// The save of a pending edit, now (leaving the file).
    pub fn save_now(&mut self) -> Option<SaveRequest> {
        self.autosave.save_now(&self.buffer)
    }

    /// The revision a save must expect: the file as last read or written.
    pub fn expected_revision(&self) -> Option<&str> {
        self.disk_revision.as_deref()
    }

    pub fn is_saving(&self) -> bool {
        self.autosave.in_flight().is_some()
    }

    /// Records a write's outcome (the new revision, or the error text).
    pub fn finish(&mut self, now_ms: u64, result: Result<Option<String>, String>) {
        if let (Ok(revision), Some(request)) = (&result, self.autosave.in_flight()) {
            self.disk = Some(request.content.clone());
            self.disk_revision = revision.clone();
        }
        self.autosave.finish(now_ms, result, &mut self.buffer);
    }

    /// Reconciles with freshly read disk text. Ignored while our own write
    /// is in flight (the read may predate it).
    pub fn apply_disk(&mut self, file: &TextFile) -> Option<ExternalChange> {
        if self.is_saving() || file.truncated || self.truncated {
            return None;
        }
        self.disk = Some(file.content.clone());
        self.disk_revision = file.revision.clone();
        Some(
            self.buffer
                .apply_external_change(&file.content, file.revision.clone()),
        )
    }
}

/// The document of one file screen.
pub struct Document {
    panels: Rc<Panels>,
    pub location: FileLocation,
    pub scope: Option<CheckoutScope>,
    pub phase: Phase,
    pub state: Option<DocumentState>,
    pub change_base: ChangeBase,
    pub line_height: f32,
    /// Bumped when disk text replaced the view's text.
    pub external_revision: u64,
    clock: Instant,
    follow: Option<Task<()>>,
    timer: Option<Task<()>>,
}

impl Document {
    pub fn new(panels: Rc<Panels>, location: FileLocation, cx: &mut Context<Self>) -> Self {
        let mut document = Self {
            panels,
            location,
            scope: None,
            phase: Phase::Loading,
            state: None,
            change_base: ChangeBase::Unknown,
            line_height: DEFAULT_LINE_HEIGHT,
            external_revision: 0,
            clock: Instant::now(),
            follow: None,
            timer: None,
        };
        document.start(cx);
        // Leaving the file writes a pending edit.
        cx.on_release(|this, cx| {
            let Some(state) = this.state.as_mut() else {
                return;
            };
            if let Some(request) = state.save_now() {
                let (editor, path, scope, expected) = (
                    this.panels.editor.clone(),
                    this.location.path.clone(),
                    this.scope.clone(),
                    state.expected_revision().map(str::to_owned),
                );
                if let Some(scope) = scope {
                    cx.background_executor()
                        .spawn(async move {
                            editor
                                .write(&path, &request.content, expected.as_deref(), &scope)
                                .await
                                .ok();
                        })
                        .detach();
                }
            }
        })
        .detach();
        document
    }

    fn now_ms(&self) -> u64 {
        self.clock.elapsed().as_millis() as u64
    }

    pub fn text(&self) -> String {
        self.state
            .as_ref()
            .map(DocumentState::text)
            .unwrap_or_default()
    }

    pub fn is_editable(&self) -> bool {
        self.phase == Phase::Ready && self.state.as_ref().is_some_and(DocumentState::is_editable)
    }

    /// Text the gutter and Changes compare with; `None` while unknown.
    pub fn base_text(&self) -> Option<String> {
        let disk = self.state.as_ref().and_then(|s| s.disk.as_deref());
        self.change_base.text(disk).map(str::to_owned)
    }

    pub fn changed_lines(&self) -> HashSet<usize> {
        diff::changed_lines(self.base_text().as_deref(), &self.text())
    }

    /// The Changes toggle shows while the file differs from its base.
    pub fn has_changes(&self) -> bool {
        self.base_text().is_some_and(|base| base != self.text())
    }

    /// Loads, then follows the checkout while the screen lives.
    fn start(&mut self, cx: &mut Context<Self>) {
        let panels = self.panels.clone();
        let location = self.location.clone();
        self.follow = Some(cx.spawn(async move |this, cx| {
            let scope = panels
                .calls
                .scope(&location.project_id, location.session_id.as_deref())
                .await;
            let read = panels.editor.read(&location.path, &scope).await;
            let line_height = panels.editor.line_height().await.ok();
            let ready = this.update(cx, |this, cx| {
                this.scope = Some(scope.clone());
                if let Some(height) = line_height {
                    this.line_height = height;
                }
                match read {
                    Ok(file) => {
                        this.state = Some(DocumentState::loaded(&file));
                        this.phase = Phase::Ready;
                    }
                    Err(error) => this.phase = Phase::Failed(error.message),
                }
                cx.notify();
                this.phase == Phase::Ready
            });
            if !matches!(ready, Ok(true)) {
                return;
            }
            let mut updates = panels.source_control.updates(scope.clone());
            while updates.recv().await.is_some() {
                let changes = match &scope {
                    CheckoutScope::Run(session) => panels.source_control.run_diff(session).await,
                    CheckoutScope::Project(_) => panels.source_control.changes(&scope, None).await,
                };
                let base = diff::change_base(&location.path, changes.as_deref().ok());
                let file = panels.editor.read(&location.path, &scope).await.ok();
                let merged = this.update(cx, |this, cx| {
                    this.change_base = base;
                    let mut merged = false;
                    if let (Some(state), Some(file)) = (this.state.as_mut(), file.as_ref()) {
                        match state.apply_disk(file) {
                            Some(ExternalChange::Replaced) => this.external_revision += 1,
                            Some(ExternalChange::Merged) => {
                                this.external_revision += 1;
                                merged = true;
                                let now = this.now_ms();
                                if let Some(deadline) = this
                                    .state
                                    .as_mut()
                                    .and_then(|s| s.autosave_after_merge(now))
                                {
                                    this.schedule(deadline, cx);
                                }
                            }
                            _ => {}
                        }
                    }
                    cx.notify();
                    merged
                });
                match merged {
                    Ok(true) => {
                        let title = format!(
                            "“{}” has been modified externally, merging changes automatically.",
                            location.path
                        );
                        cx.update(|cx| panels.toast(title, cx));
                    }
                    Ok(false) => {}
                    Err(_) => return,
                }
            }
        }));
    }

    /// Replaces `range` (characters) with `text`.
    pub fn edit(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        let now = self.now_ms();
        if !self.is_editable() {
            return;
        }
        let deadline = self.state.as_mut().and_then(|s| s.edit(range, text, now));
        if let Some(deadline) = deadline {
            self.schedule(deadline, cx);
        }
        cx.notify();
    }

    pub fn select(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        if let Some(state) = self.state.as_mut() {
            state.select(range);
            cx.notify();
        }
    }

    pub fn undo(&mut self, redo: bool, cx: &mut Context<Self>) {
        let now = self.now_ms();
        if let Some(deadline) = self.state.as_mut().and_then(|s| s.undo(redo, now)) {
            self.schedule(deadline, cx);
        }
        cx.notify();
    }

    fn schedule(&mut self, deadline: u64, cx: &mut Context<Self>) {
        let wait = Duration::from_millis(deadline.saturating_sub(self.now_ms()));
        let timer = cx.background_executor().timer(wait);
        self.timer = Some(cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| this.save_due(cx)).ok();
        }));
    }

    fn save_due(&mut self, cx: &mut Context<Self>) {
        let now = self.now_ms();
        if let Some(request) = self.state.as_mut().and_then(|s| s.due(now)) {
            self.write(request, cx).detach();
        }
    }

    /// Writes a pending edit now (the HTML preview shows what is on disk);
    /// resolves once the write ends.
    pub fn flush(&mut self, cx: &mut Context<Self>) -> Task<()> {
        match self.state.as_mut().and_then(DocumentState::save_now) {
            Some(request) => self.write(request, cx),
            None => Task::ready(()),
        }
    }

    fn write(&mut self, request: SaveRequest, cx: &mut Context<Self>) -> Task<()> {
        let Some(scope) = self.scope.clone() else {
            return Task::ready(());
        };
        let (panels, path) = (self.panels.clone(), self.location.path.clone());
        let expected = self
            .state
            .as_ref()
            .and_then(DocumentState::expected_revision)
            .map(str::to_owned);
        cx.spawn(async move |this, cx| {
            let written = panels
                .editor
                .write(&path, &request.content, expected.as_deref(), &scope)
                .await;
            this.update(cx, |this, cx| {
                let now = this.now_ms();
                let result = written
                    .as_ref()
                    .map(|file| file.revision.clone())
                    .map_err(|error| error.message.clone());
                if let Some(state) = this.state.as_mut() {
                    state.finish(now, result);
                }
                if let Err(error) = written {
                    panels.shell.toasts.update(cx, |toasts, cx| {
                        toasts.show(
                            Toast {
                                title: format!("Failed to save file “{path}”").into(),
                                description: Some(format!("{}. Make a backup of the contents of this file now to avoid losing data.", error.message).into()),
                                action: None,
                            },
                            DEFAULT_DURATION,
                            cx,
                        )
                    });
                }
                // An edit during the write queued one follow-up save.
                this.save_due(cx);
                cx.notify();
            })
            .ok();
        })
    }
}

impl DocumentState {
    /// Merged unsaved text still needs saving.
    fn autosave_after_merge(&mut self, now_ms: u64) -> Option<u64> {
        self.autosave.on_edit(now_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(content: &str) -> TextFile {
        TextFile {
            path: "a.ts".into(),
            content: content.into(),
            size: content.len() as u64,
            truncated: false,
            revision: Some("r1".into()),
        }
    }

    #[test]
    fn the_first_edit_schedules_a_save_two_seconds_later() {
        let mut state = DocumentState::loaded(&file("one\n"));
        assert_eq!(state.edit(0..3, "two", 100), Some(2100));
        // Further edits do not push it back.
        assert_eq!(state.edit(3..3, "!", 1500), None);
        assert_eq!(state.due(2000), None);
        let request = state.due(2100).expect("the save is due");
        assert_eq!(request.content, "two!\n");
        assert!(state.is_saving());
        state.finish(2200, Ok(Some("r2".into())));
        assert!(!state.is_saving());
        assert_eq!(state.disk.as_deref(), Some("two!\n"));
        assert_eq!(state.due(9000), None, "nothing left to save");
    }

    #[test]
    fn an_edit_during_a_write_saves_once_more_after_it() {
        let mut state = DocumentState::loaded(&file("a"));
        state.edit(1..1, "b", 0);
        let first = state.due(2000).unwrap();
        assert_eq!(first.content, "ab");
        state.edit(2..2, "c", 2100);
        assert!(state.save_now().is_none(), "one write at a time");
        state.finish(2200, Ok(None));
        assert_eq!(state.due(2200).unwrap().content, "abc");
    }

    #[test]
    fn disk_changes_merge_into_unsaved_text_but_not_during_a_write() {
        let mut state = DocumentState::loaded(&file("top\nmiddle\nbottom\n"));
        state.edit(0..3, "TOP", 0);
        let merged = state.apply_disk(&file("top\nmiddle\nbottom\nend\n"));
        assert_eq!(merged, Some(ExternalChange::Merged));
        assert_eq!(state.text(), "TOP\nmiddle\nbottom\nend\n");
        let _ = state.due(2000).unwrap();
        assert_eq!(state.apply_disk(&file("other\n")), None);
        let mut clean = DocumentState::loaded(&file("x"));
        assert_eq!(clean.apply_disk(&file("y")), Some(ExternalChange::Replaced));
        assert_eq!(clean.text(), "y");
    }

    /// A save names the revision the text was based on, so the server
    /// refuses it when another writer changed the file since.
    #[test]
    fn saves_expect_the_revision_last_read_or_written() {
        let mut state = DocumentState::loaded(&file("a"));
        assert_eq!(state.expected_revision(), Some("r1"));
        state.edit(1..1, "b", 0);
        let _ = state.due(2000).unwrap();
        state.finish(2100, Err("conflict".into()));
        assert_eq!(
            state.expected_revision(),
            Some("r1"),
            "a refused write changes nothing"
        );
        let mut newer = file("a\nfrom disk");
        newer.revision = Some("r3".into());
        state.apply_disk(&newer);
        assert_eq!(state.expected_revision(), Some("r3"));
        assert!(state.save_now().is_some(), "the merged text is unsaved");
        state.finish(2200, Ok(Some("r4".into())));
        assert_eq!(state.expected_revision(), Some("r4"));
    }

    #[test]
    fn a_truncated_preview_is_never_edited() {
        let mut preview = file("head");
        preview.truncated = true;
        let mut state = DocumentState::loaded(&preview);
        assert_eq!(state.edit(0..0, "x", 0), None);
        assert_eq!(state.text(), "head");
    }
}
