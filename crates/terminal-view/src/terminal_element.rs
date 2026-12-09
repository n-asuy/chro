//! GPUI rendering for the visible terminal grid.

use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, FontWeight, Rgba};
use terminal_core::{Cell, Color, GridSnapshot, Selection, Style};

pub const CELL_WIDTH: f32 = 8.0;
/// Terminal text is set in the bundled monospace family on every platform.
pub const TERMINAL_FONT: &str = ui_core::TYPOGRAPHY.mono_family;
pub const LINE_HEIGHT: f32 = 18.0;

/// Render styled terminal cells. Adjacent cells with identical style are
/// batched into a single element to keep the number of GPUI elements bounded.
pub fn grid_element(snapshot: &GridSnapshot, selection: Option<Selection>) -> AnyElement {
    let cursor_visible = snapshot.cursor.visible && snapshot.display_offset == 0;
    div()
        .flex()
        .flex_col()
        .font_family(TERMINAL_FONT)
        .text_size(px(12.5))
        .line_height(px(LINE_HEIGHT))
        .children(snapshot.cells.iter().enumerate().map(|(row_index, row)| {
            row_element(
                row_index,
                row,
                (cursor_visible && snapshot.cursor.row == row_index)
                    .then_some(snapshot.cursor.column),
                selection,
            )
        }))
        .into_any_element()
}

/// Build one retained terminal row. `TerminalSession` stores each row in its
/// own GPUI entity, so unchanged rows keep their layout/paint state while the
/// model updates only the rows reported by `take_dirty_rows`.
pub fn row_element(
    row_index: usize,
    row: &[Cell],
    cursor_column: Option<usize>,
    selection: Option<Selection>,
) -> AnyElement {
    let mut runs = Vec::new();
    let mut column = 0;
    while column < row.len() {
        let selected = selection.is_some_and(|range| position_selected(range, row_index, column));
        let cursor = cursor_column == Some(column);
        let start = column;
        let style = row[column].style;
        let mut text = String::new();
        let mut cell_count = 0;
        while column < row.len() {
            let cell = &row[column];
            let next_selected =
                selection.is_some_and(|range| position_selected(range, row_index, column));
            let next_cursor = cursor_column == Some(column);
            if cell.style != style || next_selected != selected || next_cursor != cursor {
                break;
            }
            if !cell.wide_continuation {
                text.push_str(cell_text(cell));
            }
            cell_count += 1;
            column += 1;
        }
        runs.push(run_element(
            start, cell_count, text, style, selected, cursor,
        ));
    }
    div()
        .id(("terminal-grid-row", row_index))
        .h(px(LINE_HEIGHT))
        .flex_none()
        .flex()
        .flex_row()
        .font_family(TERMINAL_FONT)
        .text_size(px(12.5))
        .line_height(px(LINE_HEIGHT))
        .children(runs)
        .into_any_element()
}

fn run_element(
    _start: usize,
    cell_count: usize,
    text: String,
    style: Style,
    selected: bool,
    cursor: bool,
) -> AnyElement {
    let (mut foreground, mut background) = (
        terminal_color(style.foreground, false),
        terminal_color(style.background, true),
    );
    if style.inverse {
        std::mem::swap(&mut foreground, &mut background);
    }
    if selected {
        background = rgb(0x36577A);
        foreground = rgb(0xF3F7FA);
    }
    if cursor {
        background = rgb(0xD9DEE7);
        foreground = rgb(0x181A1F);
    }
    div()
        .w(px(CELL_WIDTH * cell_count as f32))
        .h(px(LINE_HEIGHT))
        .flex_none()
        .overflow_hidden()
        .text_color(foreground)
        .bg(background)
        .when(style.bold, |run| run.font_weight(FontWeight::BOLD))
        .when(style.italic, |run| run.italic())
        .when(style.underline, |run| run.underline())
        .opacity(if style.dim { 0.65 } else { 1.0 })
        .child(text)
        .into_any_element()
}

fn cell_text(cell: &Cell) -> &str {
    if cell.text.is_empty() {
        " "
    } else {
        &cell.text
    }
}

fn position_selected(selection: Selection, row: usize, column: usize) -> bool {
    let position = (row, column);
    let (start, end) = if selection.start <= selection.end {
        (selection.start, selection.end)
    } else {
        (selection.end, selection.start)
    };
    position >= start && position <= end
}

fn terminal_color(color: Color, background: bool) -> Rgba {
    match color {
        Color::Default if background => rgb(0x14161A),
        Color::Default => rgb(0xD2D6DE),
        Color::Indexed(index) => indexed_color(index),
        Color::Rgb(red, green, blue) => {
            rgb((u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue))
        }
    }
}

fn indexed_color(index: u8) -> Rgba {
    const ANSI: [u32; 16] = [
        0x1B1D23, 0xE06C75, 0x98C379, 0xE5C07B, 0x61AFEF, 0xC678DD, 0x56B6C2, 0xD7DAE0, 0x5C6370,
        0xFF7A85, 0xB3D68C, 0xF2D38A, 0x78B9F2, 0xD79AE8, 0x76CDD5, 0xFFFFFF,
    ];
    if let Some(color) = ANSI.get(usize::from(index)) {
        return rgb(*color);
    }
    if index >= 232 {
        let channel = 8 + u32::from(index - 232) * 10;
        return rgb((channel << 16) | (channel << 8) | channel);
    }
    let cube = index.saturating_sub(16);
    let red = cube / 36;
    let green = (cube % 36) / 6;
    let blue = cube % 6;
    let channel = |value: u8| {
        if value == 0 {
            0
        } else {
            55 + u32::from(value) * 40
        }
    };
    rgb((channel(red) << 16) | (channel(green) << 8) | channel(blue))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_is_inclusive_and_direction_independent() {
        let forward = Selection {
            start: (1, 2),
            end: (2, 1),
        };
        let reverse = Selection {
            start: (2, 1),
            end: (1, 2),
        };
        assert!(position_selected(forward, 1, 2));
        assert!(position_selected(forward, 2, 1));
        assert_eq!(
            position_selected(forward, 1, 4),
            position_selected(reverse, 1, 4)
        );
    }
}
