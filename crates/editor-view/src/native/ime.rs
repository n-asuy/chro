//! Preserve the original selection through one complete marked-text transaction.

use super::*;

pub(super) struct CompositionOrigin {
    history: engine::History,
    range: TextRange,
    text: String,
    anchor: Position,
    head: Position,
    dirty: bool,
}

impl NativeDocument {
    pub fn replace_and_mark_utf16(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
    ) -> Vec<Effect> {
        if !self.surface.is_composing() && !text.is_empty() {
            if let Some(range) = range {
                self.surface.set_selection_utf16(range, false);
            }
            let session = &self.surface.session;
            let range = session.cursor.selection().range.normalized();
            self.composition_origin = Some(CompositionOrigin {
                history: session.history.clone(),
                range,
                text: session.buffer.slice(range),
                anchor: session.cursor.anchor,
                head: session.cursor.head,
                dirty: session.dirty,
            });
        }
        let effects = self.surface.replace_and_mark_utf16(None, text, selection);
        if text.is_empty() {
            self.restore_cancelled_composition(effects)
        } else {
            effects
        }
    }

    pub fn replace_text_utf16(&mut self, range: Option<Range<usize>>, text: &str) -> Vec<Effect> {
        let composing = self.surface.is_composing();
        let effects = self.surface.replace_text_utf16(range, text);
        if composing {
            if text.is_empty() {
                return self.restore_cancelled_composition(effects);
            }
            self.record_composition(text.chars().count());
        }
        effects
    }

    pub fn unmark(&mut self) -> Vec<Effect> {
        let length = self
            .surface
            .session
            .composition
            .as_ref()
            .map(|composition| composition.text.chars().count());
        let effects = self.surface.unmark();
        if let Some(length) = length {
            self.record_composition(length);
        }
        effects
    }

    fn record_composition(&mut self, length: usize) {
        let Some(origin) = self.composition_origin.take() else {
            return;
        };
        let history = &mut self.surface.session.history;
        *history = origin.history;
        history.break_group();
        history.record_grouped(
            engine::transaction::ReverseTransaction {
                ops: vec![engine::transaction::EditOp::Replace {
                    range: TextRange::new(
                        origin.range.start,
                        Position(origin.range.start.0 + length),
                    ),
                    text: origin.text,
                }],
                anchor_before: origin.anchor,
                cursor_before: origin.head,
            },
            UndoGroupKind::ImeComposition,
        );
        history.break_group();
    }

    fn restore_cancelled_composition(&mut self, mut effects: Vec<Effect>) -> Vec<Effect> {
        let Some(origin) = self.composition_origin.take() else {
            return effects;
        };
        if !origin.text.is_empty() {
            let command = Command::ApplyEdit {
                tx: Transaction {
                    ops: vec![engine::transaction::EditOp::Replace {
                        range: TextRange::empty(origin.range.start),
                        text: origin.text,
                    }],
                    anchor_after: origin.anchor,
                    cursor_after: origin.head,
                },
                group: UndoGroupKind::Boundary,
            };
            effects.extend(
                self.surface
                    .handle_event(HostEvent::EngineCommand(command))
                    .effects,
            );
        }
        self.surface.session.history = origin.history;
        self.surface.session.cursor.anchor = origin.anchor;
        self.surface.session.cursor.head = origin.head;
        self.surface.session.dirty = origin.dirty;
        effects
    }
}
