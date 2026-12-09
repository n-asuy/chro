//! Reference keyboard semantics expressed as engine transactions.

use super::*;
use engine::transaction::EditOp;

impl NativeDocument {
    pub fn dispatch(&mut self, command: Command) -> editor_api::SurfaceUpdate {
        if self.surface.is_composing() {
            self.unmark();
        }
        let command = match command {
            Command::Wrap { marker } => self.inline_edit(&marker, false),
            Command::ToggleComment => self.inline_edit("%%", true),
            Command::ToggleList(engine::command::ListKind::Task) => self.checklist_edit(),
            command => command,
        };
        self.surface.handle_event(HostEvent::EngineCommand(command))
    }

    pub fn link_edit(&self) -> Command {
        let range = self.surface.session.cursor.selection().range.normalized();
        let selected = self.surface.session.buffer.slice(range);
        let cursor = if range.is_empty() {
            range.start.0 + 1
        } else {
            range.end.0 + 3
        };
        edit(
            range,
            format!("[{selected}]()"),
            Position(cursor),
            Position(cursor),
        )
    }

    fn inline_edit(&self, marker: &str, select_word: bool) -> Command {
        let buffer = &self.surface.session.buffer;
        let original = self.surface.session.cursor.selection().range.normalized();
        let collapsed = original.is_empty();
        let position = self.surface.session.cursor.head;
        let range = if collapsed {
            let word = text::movement::word_range_at(buffer, position);
            if buffer
                .slice(word)
                .chars()
                .any(|ch| ch.is_alphanumeric() || ch == '_')
            {
                word
            } else {
                original
            }
        } else {
            original
        };
        let selected = buffer.slice(range);
        let n = marker.chars().count();
        let outside = if range.start.0 >= n && range.end.0 + n <= buffer.len_chars() {
            if marker == "*" || marker == "**" {
                let mut left = range.start.0;
                while left > 0 && buffer.char_at(Position(left - 1)) == Some('*') {
                    left -= 1;
                }
                let mut right = range.end.0;
                while buffer.char_at(Position(right)) == Some('*') {
                    right += 1;
                }
                if marker == "*" {
                    (range.start.0 - left) % 2 == 1 && (right - range.end.0) % 2 == 1
                } else {
                    range.start.0 - left >= 2 && right - range.end.0 >= 2
                }
            } else {
                buffer.slice(TextRange::new(Position(range.start.0 - n), range.start)) == marker
                    && buffer.slice(TextRange::new(range.end, Position(range.end.0 + n))) == marker
            }
        } else {
            false
        };
        if outside {
            let replaced = TextRange::new(Position(range.start.0 - n), Position(range.end.0 + n));
            let anchor = if collapsed {
                Position(position.0 - n)
            } else {
                Position(range.start.0 - n)
            };
            let head = if collapsed {
                anchor
            } else {
                Position(range.end.0 - n)
            };
            return edit(replaced, selected, anchor, head);
        }
        if !collapsed
            && selected.starts_with(marker)
            && selected.ends_with(marker)
            && selected.chars().count() >= 2 * n
        {
            let text: String = selected
                .chars()
                .skip(n)
                .take(selected.chars().count() - 2 * n)
                .collect();
            return edit(range, text, range.start, Position(range.end.0 - 2 * n));
        }
        let text = format!("{marker}{selected}{marker}");
        if collapsed && (!select_word || range.is_empty()) {
            let cursor = Position(
                position.0
                    + if !range.is_empty() && position == range.end {
                        2 * n
                    } else {
                        n
                    },
            );
            edit(range, text, cursor, cursor)
        } else {
            edit(
                range,
                text,
                Position(range.start.0 + n),
                Position(range.end.0 + n),
            )
        }
    }

    fn checklist_edit(&self) -> Command {
        let buffer = &self.surface.session.buffer;
        let range = self.surface.session.cursor.selection().range.normalized();
        let first = buffer.line_of(range.start);
        let last = buffer.line_of(range.end);
        let mut edits = Vec::new();
        for row in first..=last {
            let line = buffer.line_str(row);
            let markup = line_markup(&line);
            let (byte, removed, inserted) = if let Some(bracket) = markup.task {
                let checked = line.as_bytes()[bracket + 1] != b' ';
                (bracket + 1, 1, if checked { " " } else { "x" }.to_string())
            } else if let Some(end) = markup.marker_end {
                (end, 0, "[ ] ".to_string())
            } else {
                (markup.quote_end, 0, "- [ ] ".to_string())
            };
            let at = buffer.line_start(row).0 + line[..byte].chars().count();
            edits.push((at, removed, inserted));
        }
        let map = |position: Position| {
            let delta: isize = edits
                .iter()
                .filter(|(at, _, _)| *at <= position.0)
                .map(|(_, removed, inserted)| inserted.chars().count() as isize - *removed as isize)
                .sum();
            Position(position.0.saturating_add_signed(delta))
        };
        let tx = Transaction {
            anchor_after: map(self.surface.session.cursor.anchor),
            cursor_after: map(self.surface.session.cursor.head),
            ops: edits
                .into_iter()
                .rev()
                .map(|(at, removed, inserted)| EditOp::Replace {
                    range: TextRange::new(Position(at), Position(at + removed)),
                    text: inserted,
                })
                .collect(),
        };
        Command::ApplyEdit {
            tx,
            group: UndoGroupKind::Boundary,
        }
    }
}

fn edit(range: TextRange, text: String, anchor_after: Position, cursor_after: Position) -> Command {
    Command::ApplyEdit {
        tx: Transaction {
            ops: vec![EditOp::Replace { range, text }],
            anchor_after,
            cursor_after,
        },
        group: UndoGroupKind::Boundary,
    }
}

pub fn soft_break_prefix(line: &str, literal: bool) -> String {
    let indent: String = line
        .chars()
        .take_while(|ch| matches!(ch, ' ' | '\t'))
        .collect();
    if literal {
        return indent;
    }
    let markup = line_markup(line);
    let end = markup.content_start;
    line[..end]
        .chars()
        .map(|ch| if ch == '>' || ch == '\t' { ch } else { ' ' })
        .collect()
}

struct LineMarkup {
    quote_end: usize,
    marker_end: Option<usize>,
    task: Option<usize>,
    content_start: usize,
}

fn line_markup(line: &str) -> LineMarkup {
    let bytes = line.as_bytes();
    let whitespace = |at: usize| bytes.get(at).is_some_and(|ch| *ch == b' ' || *ch == b'\t');
    let mut at = 0;
    while whitespace(at) {
        at += 1;
    }
    let mut quote_end = 0;
    while bytes.get(at) == Some(&b'>') {
        at += 1;
        if whitespace(at) {
            at += 1;
        }
        quote_end = at;
        while whitespace(at) {
            at += 1;
        }
    }
    let marker_start = at;
    if bytes.get(at).is_some_and(|ch| b"-*+".contains(ch)) && whitespace(at + 1) {
        at += 1;
    } else {
        while bytes.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
        }
        if at > marker_start
            && bytes.get(at).is_some_and(|ch| b".)".contains(ch))
            && whitespace(at + 1)
        {
            at += 1;
        } else {
            at = marker_start;
        }
    }
    let marker_end = if at > marker_start {
        while whitespace(at) {
            at += 1;
        }
        Some(at)
    } else {
        None
    };
    let task =
        if marker_end.is_some() && bytes.get(at) == Some(&b'[') && bytes.get(at + 2) == Some(&b']')
        {
            let task = at;
            at += 3;
            while whitespace(at) {
                at += 1;
            }
            Some(task)
        } else {
            None
        };
    LineMarkup {
        quote_end,
        marker_end,
        task,
        content_start: at,
    }
}
