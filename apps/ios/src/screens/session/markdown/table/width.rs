//! Widths in points. Only the measurement pass needs the window's fonts.
use super::{Inline, Table, BODY, HEADER};
use crate::theme::{TextStyle, FAMILY, MONO_FAMILY};
use gpui::{font, px, FontWeight, TextRun, Window};

#[derive(Default, Clone, Copy)]
pub(super) struct ColumnMeasure {
    natural: f32,
    longest: f32,
    pub numeric: bool,
    pub all_code: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum WidthLimits {
    Inline,
    Sheet,
}

fn numeric(text: &str) -> bool {
    let text = text.strip_prefix(['+', '-']).unwrap_or(text);
    let text = text.strip_prefix(['¥', '$', '€']).unwrap_or(text);
    let text = text.strip_suffix('%').unwrap_or(text).trim_end();
    text.starts_with(|c: char| c.is_ascii_digit())
        && text
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, ',' | '.'))
}

pub(super) fn code_only(cell: &Inline) -> bool {
    matches!(&cell.spans[..], [(range, span)] if span.code && cell.text[range.clone()] == *cell.text.trim())
        && cell.images.is_empty()
}

fn measure(text: &str, face: TextStyle, window: &Window) -> f32 {
    let mut font = font(if face.mono { MONO_FAMILY } else { FAMILY });
    font.weight = FontWeight(face.weight);
    let run = TextRun {
        len: text.len(),
        font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    f32::from(
        window
            .text_system()
            .shape_line(text.into(), px(face.size), &[run], None)
            .width(),
    )
}

impl ColumnMeasure {
    fn include(&mut self, cell: &Inline, face: TextStyle, window: &Window) {
        let mut natural = 0.;
        let mut start = 0;
        let plain = |text: &str| {
            if text.is_empty() {
                return (0., 0.);
            }
            let width = measure(text, face, window);
            // CJK breaks between characters. Keep identifiers, URLs and numbers together.
            let mut longest = 0f32;
            let mut word = 0;
            for (i, ch) in text.char_indices() {
                if ch.is_ascii_alphanumeric() || "_-./:+()#%".contains(ch) {
                    continue;
                }
                if word < i {
                    longest = longest.max(measure(&text[word..i], face, window));
                }
                word = i + ch.len_utf8();
                if !ch.is_whitespace() {
                    longest = longest.max(measure(&text[i..word], face, window));
                }
            }
            if word < text.len() {
                longest = longest.max(measure(&text[word..], face, window));
            }
            (width, longest)
        };
        for (range, _) in cell.spans.iter().filter(|(_, span)| span.code) {
            let (width, longest) = plain(&cell.text[start..range.start]);
            let code = measure(
                &cell.text[range.clone()],
                TextStyle::new(12.5).mono(),
                window,
            ) + 8.;
            natural += width + code;
            self.longest = self.longest.max(longest).max(code);
            start = range.end;
        }
        let (width, longest) = plain(&cell.text[start..]);
        self.natural = self.natural.max(natural + width);
        self.longest = self.longest.max(longest);
    }

    pub fn nowrap(self) -> bool {
        self.numeric || self.all_code
    }

    fn limits(self, mode: WidthLimits) -> (f32, f32, f32) {
        let sheet = mode == WidthLimits::Sheet;
        if self.all_code {
            (84., if sheet { 360. } else { 320. }, 1.)
        } else if self.natural <= 96. {
            (84., if sheet { 140. } else { 120. }, 1.)
        } else if self.natural <= 280. {
            (120., if sheet { 220. } else { 180. }, 1.)
        } else if self.natural <= 1120. {
            if sheet {
                (200., 300., 3.)
            } else {
                (180., 260., 3.)
            }
        } else if sheet {
            (260., 340., 5.)
        } else {
            (240., 280., 5.)
        }
    }
}

impl Table {
    pub(super) fn measure(&self, window: &Window) -> Vec<ColumnMeasure> {
        self.header
            .iter()
            .enumerate()
            .map(|(i, header)| {
                let mut col = ColumnMeasure::default();
                col.include(header, HEADER, window);
                let mut seen = false;
                for cell in self.rows.iter().filter_map(|r| r.get(i)) {
                    if cell.text.trim().is_empty() && cell.images.is_empty() {
                        continue;
                    }
                    col.all_code = (!seen || col.all_code) && code_only(cell);
                    col.numeric = (!seen || col.numeric)
                        && numeric(cell.text.trim())
                        && cell.spans.is_empty()
                        && cell.images.is_empty();
                    seen = true;
                    col.include(cell, BODY, window);
                }
                col
            })
            .collect()
    }
}

pub(super) fn column_widths(
    columns: &[ColumnMeasure],
    available: f32,
    mode: WidthLimits,
) -> Vec<f32> {
    let mut room = Vec::with_capacity(columns.len());
    let mut widths = Vec::with_capacity(columns.len());
    for &column in columns {
        let (min, max, lines) = column.limits(mode);
        let floor = (column.longest + 24.).clamp(min, max);
        let width = (column.natural / lines + 24.).clamp(floor, max).ceil();
        widths.push(width);
        room.push(if column.nowrap() { 0. } else { width - floor });
    }
    let sum: f32 = widths.iter().sum();
    if sum < available && sum > 0. {
        let mut remaining = available;
        if let Some((last, others)) = widths.split_last_mut() {
            for width in others {
                *width = (*width * available / sum).floor();
                remaining -= *width;
            }
            *last = remaining;
        }
    } else if sum > available {
        peek(&mut widths, &room, available);
    }
    widths
}

/// Prefer a full last column, otherwise reveal 40pt of the next one or leave
/// at least 32pt beyond the edge. Never take space from unwrapped columns.
fn peek(widths: &mut [f32], room: &[f32], available: f32) {
    let mut visible = available;
    let Some(k) = widths.iter().position(|&width| {
        if width > visible {
            return true;
        }
        visible -= width;
        false
    }) else {
        return;
    };
    let hidden = widths[k] - visible;
    let last = k + 1 == widths.len();
    let mut shrink = |count: usize, amount: f32| {
        let total: f32 = room[..count].iter().sum();
        if total < amount {
            return false;
        }
        for (width, space) in widths[..count].iter_mut().zip(room) {
            *width -= (amount * space / total).ceil();
        }
        true
    };
    if hidden < 32. {
        if !shrink(k + 1, if last { hidden } else { hidden + 40. }) {
            widths[k] += 32. - hidden;
        }
    } else if visible < 40. && k > 0 {
        shrink(k, 40. - visible);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use WidthLimits::*;

    fn plain(natural: f32) -> ColumnMeasure {
        ColumnMeasure {
            natural,
            longest: 14.,
            ..Default::default()
        }
    }

    #[test]
    fn thresholds_and_unbreakable_tokens_use_the_two_sets_of_limits() {
        let cols = [
            plain(12.),
            plain(96.),
            plain(96.1),
            plain(280.),
            plain(281.),
            plain(1120.),
            plain(1121.),
            plain(1800.),
            ColumnMeasure {
                longest: 209.,
                ..plain(300.)
            },
            ColumnMeasure {
                all_code: true,
                ..plain(410.)
            },
        ];
        assert_eq!(
            column_widths(&cols, 84., Inline),
            [84., 120., 121., 180., 180., 260., 249., 280., 233., 320.]
        );
        assert_eq!(
            column_widths(&cols, 84., Sheet),
            [84., 120., 121., 220., 200., 300., 260., 340., 233., 360.]
        );
    }

    #[test]
    fn fitting_columns_share_the_remainder_and_peeking_protects_numbers_and_code() {
        assert_eq!(
            column_widths(&[plain(24.), plain(96.)], 355., Inline),
            [146., 209.]
        );
        assert_eq!(
            column_widths(&[plain(96.), plain(96.)], 230., Inline),
            [115., 115.]
        );
        let cols = [
            ColumnMeasure {
                numeric: true,
                ..plain(96.)
            },
            plain(120.),
            ColumnMeasure {
                all_code: true,
                ..plain(80.)
            },
        ];
        assert_eq!(column_widths(&cols, 290., Inline), [120., 130., 104.]);
        assert_eq!(column_widths(&cols, 250., Inline), [120., 162., 104.]);
        assert_eq!(
            column_widths(&[plain(96.); 4], 224., Inline),
            [92., 92., 120., 120.]
        );
    }

    #[test]
    fn numeric_cells_understand_currency_and_percent_but_not_identifiers() {
        for value in ["-¥1,200", "+42.5 %", "$20", "0"] {
            assert!(numeric(value));
        }
        for value in ["", "A12", "12件", "12/5", "€"] {
            assert!(!numeric(value));
        }
    }
}
