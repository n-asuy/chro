//! A bounded VT grid driven by the `vte` parser.
//!
//! This is intentionally headless: it produces styled cells and dirty rows,
//! while GPUI decides how to shape and paint them.

use std::collections::{BTreeSet, VecDeque};

use unicode_width::UnicodeWidthChar;
use vte::{Params, Parser, Perform};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Style {
    pub foreground: Color,
    pub background: Color,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub strikethrough: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    pub style: Style,
    pub wide_continuation: bool,
}

impl Cell {
    fn blank(style: Style) -> Self {
        Self {
            text: " ".into(),
            style,
            wide_continuation: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Bar,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cursor {
    pub row: usize,
    pub column: usize,
    pub visible: bool,
    pub shape: CursorShape,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TerminalModes {
    pub application_cursor: bool,
    pub bracketed_paste: bool,
    pub mouse_tracking: bool,
    pub mouse_motion: bool,
    pub mouse_any_motion: bool,
    pub utf8_mouse: bool,
    pub sgr_mouse: bool,
    pub alternate_screen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub start: (usize, usize),
    pub end: (usize, usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchMatch {
    /// Zero-based line in scrollback followed by the active screen.
    pub line: usize,
    pub start_column: usize,
    pub end_column: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridSnapshot {
    pub rows: usize,
    pub columns: usize,
    pub cells: Vec<Vec<Cell>>,
    pub cursor: Cursor,
    pub modes: TerminalModes,
    pub title: Option<String>,
    pub display_offset: usize,
    pub scrollback_len: usize,
}

#[derive(Debug, Clone)]
struct Screen {
    rows: usize,
    columns: usize,
    cells: Vec<Vec<Cell>>,
    cursor: Cursor,
    saved_cursor: Cursor,
    style: Style,
    wrap_pending: bool,
}

impl Screen {
    fn new(columns: usize, rows: usize) -> Self {
        let columns = columns.max(1);
        let rows = rows.max(1);
        Self {
            rows,
            columns,
            cells: vec![vec![Cell::blank(Style::default()); columns]; rows],
            cursor: Cursor {
                visible: true,
                ..Cursor::default()
            },
            saved_cursor: Cursor::default(),
            style: Style::default(),
            wrap_pending: false,
        }
    }

    fn clear(&mut self) {
        self.cells = vec![vec![Cell::blank(self.style); self.columns]; self.rows];
        self.cursor.row = 0;
        self.cursor.column = 0;
        self.wrap_pending = false;
    }

    fn resize(&mut self, columns: usize, rows: usize) -> Vec<Vec<Cell>> {
        let columns = columns.max(1);
        let rows = rows.max(1);
        let removed = if self.cells.len() > rows {
            self.cells.drain(..self.cells.len() - rows).collect()
        } else {
            Vec::new()
        };
        while self.cells.len() < rows {
            self.cells.push(vec![Cell::blank(self.style); self.columns]);
        }
        for row in &mut self.cells {
            row.resize(columns, Cell::blank(self.style));
            if row.last().is_some_and(|cell| cell.wide_continuation) {
                *row.last_mut().expect("row is non-empty") = Cell::blank(self.style);
            }
        }
        self.columns = columns;
        self.rows = rows;
        self.cursor.row = self.cursor.row.min(rows - 1);
        self.cursor.column = self.cursor.column.min(columns - 1);
        self.saved_cursor.row = self.saved_cursor.row.min(rows - 1);
        self.saved_cursor.column = self.saved_cursor.column.min(columns - 1);
        removed
    }
}

pub struct TerminalModel {
    parser: Parser,
    primary: Screen,
    alternate: Screen,
    use_alternate: bool,
    modes: TerminalModes,
    scrollback: VecDeque<Vec<Cell>>,
    max_scrollback: usize,
    display_offset: usize,
    title: Option<String>,
    dirty_rows: BTreeSet<usize>,
    selection: Option<Selection>,
}

impl TerminalModel {
    pub fn new(columns: usize, rows: usize, max_scrollback: usize) -> Self {
        let rows = rows.max(1);
        Self {
            parser: Parser::new(),
            primary: Screen::new(columns, rows),
            alternate: Screen::new(columns, rows),
            use_alternate: false,
            modes: TerminalModes::default(),
            scrollback: VecDeque::new(),
            max_scrollback,
            display_offset: 0,
            title: None,
            dirty_rows: (0..rows).collect(),
            selection: None,
        }
    }

    pub fn advance(&mut self, bytes: &[u8]) {
        let was_at_bottom = self.display_offset == 0;
        let mut history_lines_added = 0;
        let Self {
            parser,
            primary,
            alternate,
            use_alternate,
            modes,
            scrollback,
            max_scrollback,
            title,
            dirty_rows,
            ..
        } = self;
        let mut performer = GridPerformer {
            primary,
            alternate,
            use_alternate,
            modes,
            scrollback,
            max_scrollback: *max_scrollback,
            title,
            dirty_rows,
            history_lines_added: &mut history_lines_added,
        };
        parser.advance(&mut performer, bytes);
        self.modes.alternate_screen = self.use_alternate;
        if was_at_bottom {
            self.display_offset = 0;
        } else {
            // Keep the same historical text under the user's eyes while new
            // process output scrolls at the bottom of the terminal.
            self.display_offset = self
                .display_offset
                .saturating_add(history_lines_added)
                .min(self.scrollback.len());
            self.dirty_rows.extend(0..self.active().rows);
        }
    }

    pub fn resize(&mut self, columns: usize, rows: usize) {
        let removed = self.primary.resize(columns, rows);
        for row in removed {
            self.push_scrollback(row);
        }
        self.alternate.resize(columns, rows);
        self.dirty_rows = (0..rows.max(1)).collect();
        self.display_offset = self.display_offset.min(self.scrollback.len());
    }

    pub fn scroll_display(&mut self, delta: isize) {
        self.display_offset = if delta >= 0 {
            self.display_offset
                .saturating_add(delta as usize)
                .min(self.scrollback.len())
        } else {
            self.display_offset.saturating_sub(delta.unsigned_abs())
        };
        self.dirty_rows = (0..self.active().rows).collect();
    }

    pub fn scroll_to_bottom(&mut self) {
        self.display_offset = 0;
        self.dirty_rows = (0..self.active().rows).collect();
    }

    pub fn snapshot(&self) -> GridSnapshot {
        let active = self.active();
        let cells = if self.use_alternate || self.display_offset == 0 {
            active.cells.clone()
        } else {
            let history_len = self.scrollback.len();
            let end = history_len
                .saturating_add(active.cells.len())
                .saturating_sub(self.display_offset);
            let start = end.saturating_sub(active.rows);
            let mut visible = (start..end)
                .filter_map(|index| {
                    if index < history_len {
                        self.scrollback.get(index)
                    } else {
                        active.cells.get(index - history_len)
                    }
                })
                .cloned()
                .collect::<Vec<_>>();
            while visible.len() < active.rows {
                visible.insert(0, vec![Cell::blank(Style::default()); active.columns]);
            }
            visible
        };
        GridSnapshot {
            rows: active.rows,
            columns: active.columns,
            cells,
            cursor: active.cursor,
            modes: self.modes,
            title: self.title.clone(),
            display_offset: self.display_offset,
            scrollback_len: self.scrollback.len(),
        }
    }

    pub fn modes(&self) -> TerminalModes {
        self.modes
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn set_selection(&mut self, selection: Option<Selection>) {
        self.selection = selection;
        self.dirty_rows = (0..self.active().rows).collect();
    }

    pub fn selection(&self) -> Option<Selection> {
        self.selection
    }

    pub fn selected_text(&self) -> Option<String> {
        let selection = self.selection?;
        let snapshot = self.snapshot();
        let (start, end) = if selection.start <= selection.end {
            (selection.start, selection.end)
        } else {
            (selection.end, selection.start)
        };
        let mut output = String::new();
        for row_index in start.0..=end.0.min(snapshot.rows.saturating_sub(1)) {
            let first = if row_index == start.0 { start.1 } else { 0 };
            let last = if row_index == end.0 {
                end.1
            } else {
                snapshot.columns.saturating_sub(1)
            };
            let row = &snapshot.cells[row_index];
            let mut line = String::new();
            for cell in row
                .iter()
                .take(last.saturating_add(1).min(row.len()))
                .skip(first.min(row.len()))
            {
                if !cell.wide_continuation {
                    line.push_str(&cell.text);
                }
            }
            output.push_str(line.trim_end());
            if row_index != end.0 {
                output.push('\n');
            }
        }
        Some(output)
    }

    /// Return the semantic word at a visible grid position. This mirrors the
    /// terminal convention where shell punctuation delimits a double-click
    /// selection instead of becoming part of a path or command token.
    pub fn word_selection_at(&self, row: usize, column: usize) -> Option<Selection> {
        const SEMANTIC_ESCAPE_CHARS: &str = ",│`|:\"' ()[]{}<>\t";

        let snapshot = self.snapshot();
        let cells = snapshot.cells.get(row)?;
        let mut column = column.min(cells.len().checked_sub(1)?);
        if cells[column].wide_continuation {
            column = column.saturating_sub(1);
        }
        let is_word = |cell: &Cell| {
            !cell.wide_continuation
                && cell
                    .text
                    .chars()
                    .next()
                    .is_some_and(|character| !SEMANTIC_ESCAPE_CHARS.contains(character))
        };
        if !is_word(&cells[column]) {
            return Some(Selection {
                start: (row, column),
                end: (row, column),
            });
        }

        let mut start = column;
        while start > 0 {
            let previous = if cells[start - 1].wide_continuation {
                start.saturating_sub(2)
            } else {
                start - 1
            };
            if !is_word(&cells[previous]) {
                break;
            }
            start = previous;
        }
        let mut end = column;
        while end + 1 < cells.len() {
            let next = if cells[end + 1].wide_continuation {
                end + 2
            } else {
                end + 1
            };
            if next >= cells.len() || !is_word(&cells[next]) {
                break;
            }
            end = next;
        }
        if end + 1 < cells.len() && cells[end + 1].wide_continuation {
            end += 1;
        }
        Some(Selection {
            start: (row, start),
            end: (row, end),
        })
    }

    /// Return a complete visible row for terminal-style triple-click
    /// selection. `selected_text` trims display padding when it is copied.
    pub fn line_selection_at(&self, row: usize) -> Option<Selection> {
        let snapshot = self.snapshot();
        (row < snapshot.rows).then_some(Selection {
            start: (row, 0),
            end: (row, snapshot.columns.saturating_sub(1)),
        })
    }

    /// Search all retained rows. Terminal search is line-oriented and uses
    /// ASCII-insensitive comparison by default while preserving exact Unicode
    /// codepoints and grid coordinates.
    pub fn search(&self, query: &str, case_sensitive: bool) -> Vec<SearchMatch> {
        let query = query.chars().collect::<Vec<_>>();
        if query.is_empty() {
            return Vec::new();
        }
        self.search_rows()
            .iter()
            .enumerate()
            .flat_map(|(line, row)| {
                let characters = row
                    .iter()
                    .enumerate()
                    .filter(|(_, cell)| !cell.wide_continuation)
                    .flat_map(|(column, cell)| {
                        cell.text.chars().map(move |character| (character, column))
                    })
                    .collect::<Vec<_>>();
                let query = &query;
                let candidate_count = characters
                    .len()
                    .checked_sub(query.len())
                    .map_or(0, |difference| difference + 1);
                (0..candidate_count).filter_map(move |start| {
                    let candidate = &characters[start..start + query.len()];
                    candidate
                        .iter()
                        .zip(query)
                        .all(|((left, _), right)| {
                            left == right || (!case_sensitive && left.eq_ignore_ascii_case(right))
                        })
                        .then(|| SearchMatch {
                            line,
                            start_column: candidate[0].1,
                            end_column: candidate[candidate.len() - 1].1,
                        })
                })
            })
            .collect()
    }

    /// Reveal a retained match and project its absolute history coordinates
    /// into the currently visible selection layer.
    pub fn reveal_search_match(&mut self, search_match: SearchMatch) -> Option<Selection> {
        let rows = self.active().rows;
        let total_lines = self.search_rows().len();
        if search_match.line >= total_lines {
            return None;
        }
        if !self.use_alternate {
            let visible_end = total_lines.saturating_sub(self.display_offset);
            let visible_start = visible_end.saturating_sub(rows);
            if search_match.line < visible_start {
                self.display_offset = total_lines
                    .saturating_sub(rows)
                    .saturating_sub(search_match.line)
                    .min(self.scrollback.len());
            } else if search_match.line >= visible_end {
                self.display_offset = total_lines
                    .saturating_sub(search_match.line.saturating_add(1))
                    .min(self.scrollback.len());
            }
        }
        let visible_end = total_lines.saturating_sub(self.display_offset);
        let visible_start = visible_end.saturating_sub(rows);
        let visible_row = search_match.line.checked_sub(visible_start)?;
        (visible_row < rows).then_some(Selection {
            start: (visible_row, search_match.start_column),
            end: (visible_row, search_match.end_column),
        })
    }

    pub fn take_dirty_rows(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.dirty_rows).into_iter().collect()
    }

    fn active(&self) -> &Screen {
        if self.use_alternate {
            &self.alternate
        } else {
            &self.primary
        }
    }

    fn search_rows(&self) -> Vec<&Vec<Cell>> {
        if self.use_alternate {
            self.alternate.cells.iter().collect()
        } else {
            self.scrollback
                .iter()
                .chain(self.primary.cells.iter())
                .collect()
        }
    }

    fn push_scrollback(&mut self, row: Vec<Cell>) {
        if self.max_scrollback == 0 {
            return;
        }
        self.scrollback.push_back(row);
        while self.scrollback.len() > self.max_scrollback {
            self.scrollback.pop_front();
        }
    }
}

struct GridPerformer<'a> {
    primary: &'a mut Screen,
    alternate: &'a mut Screen,
    use_alternate: &'a mut bool,
    modes: &'a mut TerminalModes,
    scrollback: &'a mut VecDeque<Vec<Cell>>,
    max_scrollback: usize,
    title: &'a mut Option<String>,
    dirty_rows: &'a mut BTreeSet<usize>,
    history_lines_added: &'a mut usize,
}

impl GridPerformer<'_> {
    fn active(&self) -> &Screen {
        if *self.use_alternate {
            self.alternate
        } else {
            self.primary
        }
    }

    fn active_mut(&mut self) -> &mut Screen {
        if *self.use_alternate {
            self.alternate
        } else {
            self.primary
        }
    }

    fn mark(&mut self, row: usize) {
        self.dirty_rows.insert(row);
    }

    fn mark_all(&mut self) {
        self.dirty_rows.extend(0..self.active().rows);
    }

    fn push_scrollback(&mut self, row: Vec<Cell>) {
        if self.max_scrollback == 0 {
            return;
        }
        *self.history_lines_added = self.history_lines_added.saturating_add(1);
        self.scrollback.push_back(row);
        while self.scrollback.len() > self.max_scrollback {
            self.scrollback.pop_front();
        }
    }

    fn linefeed(&mut self) {
        let should_scroll = self.active().cursor.row + 1 >= self.active().rows;
        if should_scroll {
            let blank = vec![Cell::blank(self.active().style); self.active().columns];
            let removed = {
                let screen = self.active_mut();
                let removed = screen.cells.remove(0);
                screen.cells.push(blank);
                screen.cursor.row = screen.rows - 1;
                screen.wrap_pending = false;
                removed
            };
            if !*self.use_alternate {
                self.push_scrollback(removed);
            }
            self.mark_all();
        } else {
            let row = self.active().cursor.row + 1;
            let screen = self.active_mut();
            screen.cursor.row = row;
            screen.wrap_pending = false;
            self.mark(row);
        }
    }

    fn reverse_index(&mut self) {
        if self.active().cursor.row == 0 {
            let blank = vec![Cell::blank(self.active().style); self.active().columns];
            let screen = self.active_mut();
            screen.cells.pop();
            screen.cells.insert(0, blank);
            self.mark_all();
        } else {
            self.active_mut().cursor.row -= 1;
        }
    }

    fn move_cursor(&mut self, row: usize, column: usize) {
        let rows = self.active().rows;
        let columns = self.active().columns;
        let screen = self.active_mut();
        screen.cursor.row = row.min(rows - 1);
        screen.cursor.column = column.min(columns - 1);
        screen.wrap_pending = false;
    }

    fn clear_row_range(&mut self, row: usize, start: usize, end: usize) {
        let style = self.active().style;
        let columns = self.active().columns;
        if row >= self.active().rows {
            return;
        }
        let row_cells = &mut self.active_mut().cells[row];
        for cell in row_cells
            .iter_mut()
            .take(end.min(columns.saturating_sub(1)).saturating_add(1))
            .skip(start.min(columns))
        {
            *cell = Cell::blank(style);
        }
        self.mark(row);
    }

    fn params(params: &Params) -> Vec<u16> {
        params
            .iter()
            .map(|parameter| parameter.first().copied().unwrap_or(0))
            .collect()
    }

    fn count(params: &[u16]) -> usize {
        usize::from(params.first().copied().unwrap_or(1).max(1))
    }

    fn set_mode(&mut self, mode: u16, enabled: bool) {
        match mode {
            1 => self.modes.application_cursor = enabled,
            25 => self.active_mut().cursor.visible = enabled,
            1000 => self.modes.mouse_tracking = enabled,
            1002 => {
                self.modes.mouse_tracking = enabled;
                self.modes.mouse_motion = enabled;
                self.modes.mouse_any_motion = false;
            }
            1003 => {
                self.modes.mouse_tracking = enabled;
                self.modes.mouse_motion = enabled;
                self.modes.mouse_any_motion = enabled;
            }
            1005 => self.modes.utf8_mouse = enabled,
            1006 => self.modes.sgr_mouse = enabled,
            1047 | 1049 => {
                if enabled {
                    self.alternate.clear();
                }
                *self.use_alternate = enabled;
                self.modes.alternate_screen = enabled;
                self.mark_all();
            }
            2004 => self.modes.bracketed_paste = enabled,
            _ => {}
        }
    }

    fn sgr(&mut self, parameters: &[u16]) {
        let parameters = if parameters.is_empty() {
            &[0][..]
        } else {
            parameters
        };
        let mut index = 0;
        while index < parameters.len() {
            let code = parameters[index];
            let style = &mut self.active_mut().style;
            match code {
                0 => *style = Style::default(),
                1 => style.bold = true,
                2 => style.dim = true,
                3 => style.italic = true,
                4 => style.underline = true,
                7 => style.inverse = true,
                9 => style.strikethrough = true,
                22 => {
                    style.bold = false;
                    style.dim = false;
                }
                23 => style.italic = false,
                24 => style.underline = false,
                27 => style.inverse = false,
                29 => style.strikethrough = false,
                30..=37 => style.foreground = Color::Indexed((code - 30) as u8),
                39 => style.foreground = Color::Default,
                40..=47 => style.background = Color::Indexed((code - 40) as u8),
                49 => style.background = Color::Default,
                90..=97 => style.foreground = Color::Indexed((code - 90 + 8) as u8),
                100..=107 => style.background = Color::Indexed((code - 100 + 8) as u8),
                38 | 48 if parameters.get(index + 1) == Some(&5) => {
                    if let Some(color) = parameters.get(index + 2) {
                        if code == 38 {
                            style.foreground = Color::Indexed(*color as u8);
                        } else {
                            style.background = Color::Indexed(*color as u8);
                        }
                        index += 2;
                    }
                }
                38 | 48 if parameters.get(index + 1) == Some(&2) => {
                    if let (Some(red), Some(green), Some(blue)) = (
                        parameters.get(index + 2),
                        parameters.get(index + 3),
                        parameters.get(index + 4),
                    ) {
                        let color = Color::Rgb(*red as u8, *green as u8, *blue as u8);
                        if code == 38 {
                            style.foreground = color;
                        } else {
                            style.background = color;
                        }
                        index += 4;
                    }
                }
                _ => {}
            }
            index += 1;
        }
    }
}

impl Perform for GridPerformer<'_> {
    fn print(&mut self, character: char) {
        let width = UnicodeWidthChar::width(character).unwrap_or(0);
        if width == 0 {
            let row = self.active().cursor.row;
            let column = self.active().cursor.column.saturating_sub(1);
            self.active_mut().cells[row][column].text.push(character);
            self.mark(row);
            return;
        }
        if self.active().wrap_pending
            || (width == 2 && self.active().cursor.column + 1 >= self.active().columns)
        {
            self.active_mut().cursor.column = 0;
            self.linefeed();
        }
        let row = self.active().cursor.row;
        let column = self.active().cursor.column;
        let style = self.active().style;
        let columns = self.active().columns;
        let screen = self.active_mut();
        screen.cells[row][column] = Cell {
            text: character.to_string(),
            style,
            wide_continuation: false,
        };
        if width == 2 && column + 1 < columns {
            screen.cells[row][column + 1] = Cell {
                text: String::new(),
                style,
                wide_continuation: true,
            };
        }
        let next = column + width;
        if next >= columns {
            screen.cursor.column = columns - 1;
            screen.wrap_pending = true;
        } else {
            screen.cursor.column = next;
        }
        self.mark(row);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x08 => {
                let screen = self.active_mut();
                screen.cursor.column = screen.cursor.column.saturating_sub(1);
                screen.wrap_pending = false;
            }
            0x09 => {
                let column = ((self.active().cursor.column / 8) + 1) * 8;
                let last = self.active().columns - 1;
                self.active_mut().cursor.column = column.min(last);
            }
            b'\n' | 0x0b | 0x0c => self.linefeed(),
            b'\r' => {
                let screen = self.active_mut();
                screen.cursor.column = 0;
                screen.wrap_pending = false;
            }
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        let Some(command) = params
            .first()
            .and_then(|value| std::str::from_utf8(value).ok())
        else {
            return;
        };
        if matches!(command, "0" | "2") {
            *self.title = params
                .get(1)
                .and_then(|value| std::str::from_utf8(value).ok())
                .map(str::to_owned);
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        if ignore {
            return;
        }
        let params = Self::params(params);
        let count = Self::count(&params);
        match action {
            'A' => {
                let row = self.active().cursor.row.saturating_sub(count);
                self.move_cursor(row, self.active().cursor.column);
            }
            'B' | 'e' => self.move_cursor(
                self.active().cursor.row + count,
                self.active().cursor.column,
            ),
            'C' | 'a' => self.move_cursor(
                self.active().cursor.row,
                self.active().cursor.column + count,
            ),
            'D' => self.move_cursor(
                self.active().cursor.row,
                self.active().cursor.column.saturating_sub(count),
            ),
            'E' => self.move_cursor(self.active().cursor.row + count, 0),
            'F' => self.move_cursor(self.active().cursor.row.saturating_sub(count), 0),
            'G' | '`' => self.move_cursor(
                self.active().cursor.row,
                usize::from(params.first().copied().unwrap_or(1).max(1) - 1),
            ),
            'H' | 'f' => {
                let row = usize::from(params.first().copied().unwrap_or(1).max(1) - 1);
                let column = usize::from(params.get(1).copied().unwrap_or(1).max(1) - 1);
                self.move_cursor(row, column);
            }
            'J' => {
                let row = self.active().cursor.row;
                let column = self.active().cursor.column;
                match params.first().copied().unwrap_or(0) {
                    0 => {
                        self.clear_row_range(row, column, self.active().columns - 1);
                        for target in row + 1..self.active().rows {
                            self.clear_row_range(target, 0, self.active().columns - 1);
                        }
                    }
                    1 => {
                        for target in 0..row {
                            self.clear_row_range(target, 0, self.active().columns - 1);
                        }
                        self.clear_row_range(row, 0, column);
                    }
                    2 | 3 => {
                        self.active_mut().clear();
                        if params.first() == Some(&3) {
                            self.scrollback.clear();
                        }
                        self.mark_all();
                    }
                    _ => {}
                }
            }
            'K' => {
                let row = self.active().cursor.row;
                let column = self.active().cursor.column;
                match params.first().copied().unwrap_or(0) {
                    0 => self.clear_row_range(row, column, self.active().columns - 1),
                    1 => self.clear_row_range(row, 0, column),
                    2 => self.clear_row_range(row, 0, self.active().columns - 1),
                    _ => {}
                }
            }
            'm' => self.sgr(&params),
            's' => self.active_mut().saved_cursor = self.active().cursor,
            'u' => {
                let saved = self.active().saved_cursor;
                self.move_cursor(saved.row, saved.column);
            }
            'h' | 'l' if intermediates == b"?" => {
                let enabled = action == 'h';
                for mode in params {
                    self.set_mode(mode, enabled);
                }
            }
            'q' if intermediates == b" " => {
                self.active_mut().cursor.shape = match params.first().copied().unwrap_or(0) {
                    3 | 4 => CursorShape::Underline,
                    5 | 6 => CursorShape::Bar,
                    _ => CursorShape::Block,
                };
            }
            '@' => {
                let row = self.active().cursor.row;
                let column = self.active().cursor.column;
                let style = self.active().style;
                let cells = &mut self.active_mut().cells[row];
                for _ in 0..count.min(cells.len().saturating_sub(column)) {
                    cells.insert(column, Cell::blank(style));
                    cells.pop();
                }
                self.mark(row);
            }
            'P' => {
                let row = self.active().cursor.row;
                let column = self.active().cursor.column;
                let style = self.active().style;
                let cells = &mut self.active_mut().cells[row];
                for _ in 0..count.min(cells.len().saturating_sub(column)) {
                    cells.remove(column);
                    cells.push(Cell::blank(style));
                }
                self.mark(row);
            }
            'X' => self.clear_row_range(
                self.active().cursor.row,
                self.active().cursor.column,
                self.active().cursor.column + count.saturating_sub(1),
            ),
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, _intermediates: &[u8], ignore: bool, byte: u8) {
        if ignore {
            return;
        }
        match byte {
            b'7' => self.active_mut().saved_cursor = self.active().cursor,
            b'8' => {
                let cursor = self.active().saved_cursor;
                self.move_cursor(cursor.row, cursor.column);
            }
            b'D' => self.linefeed(),
            b'E' => {
                self.active_mut().cursor.column = 0;
                self.linefeed();
            }
            b'M' => self.reverse_index(),
            b'c' => {
                self.primary.clear();
                self.alternate.clear();
                *self.use_alternate = false;
                *self.modes = TerminalModes::default();
                self.scrollback.clear();
                self.mark_all();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(snapshot: &GridSnapshot, row: usize) -> String {
        snapshot.cells[row]
            .iter()
            .filter(|cell| !cell.wide_continuation)
            .map(|cell| cell.text.as_str())
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    #[test]
    fn parses_cursor_motion_colors_and_erasure() {
        let mut model = TerminalModel::new(12, 3, 100);
        model.advance(b"hello\r\x1b[2CXX\x1b[K\x1b[2;1H\x1b[31;1m!\x1b[0m");
        let snapshot = model.snapshot();
        assert_eq!(text(&snapshot, 0), "heXX");
        assert_eq!(snapshot.cells[1][0].style.foreground, Color::Indexed(1));
        assert!(snapshot.cells[1][0].style.bold);
    }

    #[test]
    fn dirty_rows_are_precise_for_cell_updates_and_full_surface_changes() {
        let mut model = TerminalModel::new(12, 3, 100);
        assert_eq!(model.take_dirty_rows(), vec![0, 1, 2]);

        model.advance(b"A");
        assert_eq!(model.take_dirty_rows(), vec![0]);
        model.advance(b"\x1b[3;1HZ");
        assert_eq!(model.take_dirty_rows(), vec![2]);

        model.set_selection(Some(Selection {
            start: (0, 0),
            end: (2, 0),
        }));
        assert_eq!(model.take_dirty_rows(), vec![0, 1, 2]);

        model.advance(b"\x1b[?1049h");
        assert_eq!(model.take_dirty_rows(), vec![0, 1, 2]);
    }

    #[test]
    fn output_keeps_a_scrollback_view_anchored_and_repaints_visible_rows() {
        let mut model = TerminalModel::new(8, 2, 100);
        model.advance(b"one\r\ntwo\r\nthree");
        model.scroll_display(1);
        let before = model.snapshot().cells;
        model.take_dirty_rows();

        model.advance(b"\r\nfour");

        let snapshot = model.snapshot();
        assert_eq!(snapshot.cells, before);
        assert_eq!(snapshot.display_offset, 2);
        assert_eq!(model.take_dirty_rows(), vec![0, 1]);
    }

    #[test]
    fn private_modes_cover_cursor_paste_and_mouse_protocols() {
        let mut model = TerminalModel::new(8, 2, 10);
        model.take_dirty_rows();
        model.advance(b"\x1b[?1h\x1b[?25l\x1b[?1003h\x1b[?1005h\x1b[?1006h\x1b[?2004h");
        let modes = model.modes();
        assert!(modes.application_cursor);
        assert!(modes.mouse_tracking);
        assert!(modes.mouse_motion);
        assert!(modes.mouse_any_motion);
        assert!(modes.utf8_mouse);
        assert!(modes.sgr_mouse);
        assert!(modes.bracketed_paste);
        assert!(!model.snapshot().cursor.visible);

        model.advance(b"\x1b[?1l\x1b[?25h\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?2004l");
        assert_eq!(model.modes(), TerminalModes::default());
        assert!(model.snapshot().cursor.visible);
    }

    #[test]
    fn preserves_wide_and_combining_characters_as_cells() {
        let mut model = TerminalModel::new(8, 2, 10);
        model.advance("A界e\u{301}".as_bytes());
        let snapshot = model.snapshot();
        assert_eq!(snapshot.cells[0][1].text, "界");
        assert!(snapshot.cells[0][2].wide_continuation);
        assert_eq!(snapshot.cells[0][3].text, "e\u{301}");
        assert_eq!(snapshot.cursor.column, 4);
    }

    #[test]
    fn alternate_screen_is_isolated_and_restores_primary() {
        let mut model = TerminalModel::new(10, 2, 10);
        model.advance(b"primary\x1b[?1049halt\x1b[?1049l");
        assert_eq!(text(&model.snapshot(), 0), "primary");
        assert!(!model.modes().alternate_screen);
    }

    #[test]
    fn scrollback_is_bounded_and_can_be_viewed() {
        let mut model = TerminalModel::new(8, 2, 2);
        model.advance(b"one\r\ntwo\r\nthree\r\nfour");
        assert_eq!(model.snapshot().scrollback_len, 2);
        model.scroll_display(1);
        let snapshot = model.snapshot();
        assert_eq!(text(&snapshot, 0), "two");
        assert_eq!(text(&snapshot, 1), "three");
    }

    #[test]
    fn selection_returns_text_without_wide_placeholders() {
        let mut model = TerminalModel::new(8, 2, 10);
        model.advance("a界b\r\nnext".as_bytes());
        model.set_selection(Some(Selection {
            start: (0, 0),
            end: (1, 3),
        }));
        assert_eq!(model.selected_text().as_deref(), Some("a界b\nnext"));
    }

    #[test]
    fn semantic_and_line_selection_match_terminal_click_conventions() {
        let mut model = TerminalModel::new(20, 2, 10);
        model.advance("open src/界.rs\r\nnext".as_bytes());
        assert_eq!(
            model.word_selection_at(0, 8),
            Some(Selection {
                start: (0, 5),
                end: (0, 13),
            })
        );
        model.set_selection(model.word_selection_at(0, 8));
        assert_eq!(model.selected_text().as_deref(), Some("src/界.rs"));

        model.set_selection(model.line_selection_at(1));
        assert_eq!(model.selected_text().as_deref(), Some("next"));
    }

    #[test]
    fn search_covers_scrollback_and_reveals_matches_in_the_viewport() {
        let mut model = TerminalModel::new(12, 2, 10);
        model.advance(b"Alpha one\r\nbeta\r\nalpha two\r\ntail");
        let matches = model.search("ALPHA", false);
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].line, 0);
        assert_eq!(matches[1].line, 2);

        let selection = model
            .reveal_search_match(matches[0])
            .expect("history match is revealable");
        model.set_selection(Some(selection));
        assert_eq!(model.snapshot().display_offset, 2);
        assert_eq!(model.selected_text().as_deref(), Some("Alpha"));
        assert!(model.search("ALPHA", true).is_empty());
    }
}
