//! The interactive terminal entity. Its process is a PTY the host owns: the
//! session names it by handle and consumes its event stream, so the same
//! entity runs on any host that reports PTYs.

use std::collections::{BTreeSet, VecDeque};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use terminal_core::transcript::{TranscriptFuture, TranscriptStore};

use futures::{FutureExt, StreamExt};

use gpui::prelude::*;
use gpui::{
    canvas, div, px, rgb, size, AnyElement, App, Bounds, ClickEvent, ClipboardItem, Context,
    Entity, FocusHandle, Focusable, InputHandler, KeyDownEvent, MouseButton as GpuiMouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, ScrollEvent, SharedString, Task,
    TouchPhase, UTF16Selection, WeakEntity, Window,
};

use fluid_ui::TextInput;
use terminal_core::{
    encode_key, encode_mouse_with_protocol, input::encode_paste, Cell, Key, Modifiers, MouseButton,
    MouseEvent, MouseEventKind, MouseProtocol, SearchMatch, Selection, TerminalId, TerminalModel,
    TerminalTranscript, DEFAULT_MAX_TRANSCRIPT_BYTES,
};
use ui_core::host::{Handle, HostError, HostFuture, PtyEvent, PtySpec, Terminals};
use ui_core::i18n::{Locale, MessageKey as M};

use crate::pane::{grid_size, header, GRID_PADDING};
use crate::terminal_element::{
    row_element_with_metrics, TerminalMetrics, DEFAULT_FONT_SIZE_INDEX, FONT_SIZES,
};

const SNAPSHOT_CHECKPOINT_INTERVAL: Duration = Duration::from_millis(250);
const CURSOR_BLINK_INTERVAL: Duration = Duration::from_millis(500);
const MAX_PENDING_INPUT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionStatus {
    Spawning,
    Ready,
    Exited(Option<i32>),
    Failed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum SelectionKind {
    #[default]
    Simple,
    Word,
    Line,
}

#[derive(Debug, Default)]
struct LineScrollAccumulator {
    remainder_px: f32,
}

impl LineScrollAccumulator {
    fn consume(&mut self, delta_px: f32, line_height: f32, phase: TouchPhase) -> isize {
        if matches!(phase, TouchPhase::Started) {
            self.remainder_px = 0.0;
        }
        if line_height <= 0.0 {
            return 0;
        }

        // Phase-boundary events can carry a real delta on macOS, so consume
        // them before discarding any residue from the completed gesture.
        self.remainder_px += delta_px;
        let rows = (self.remainder_px / line_height).trunc() as isize;
        self.remainder_px -= rows as f32 * line_height;
        if matches!(phase, TouchPhase::Ended) {
            self.remainder_px = 0.0;
        }
        rows
    }
}

struct TerminalGridRow {
    row_index: usize,
    cells: Vec<Cell>,
    cursor_column: Option<usize>,
    selection: Option<Selection>,
    metrics: TerminalMetrics,
}

impl Render for TerminalGridRow {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        row_element_with_metrics(
            self.row_index,
            &self.cells,
            self.cursor_column,
            self.selection,
            self.metrics,
        )
    }
}

/// Interactive terminal entity. It owns the PTY handle, parser/grid, input
/// focus and event subscription, so closing the tab drops the entire session
/// atomically.
pub struct TerminalSession {
    id: TerminalId,
    terminals: Rc<dyn Terminals>,
    launch: PtySpec,
    title: SharedString,
    locale: Locale,
    status: SessionStatus,
    error: Option<String>,
    /// The live PTY, from spawn completion until its exit, a failure or close.
    pty: Option<Handle>,
    /// The size the live (or spawning) PTY was last given.
    pty_size: (u16, u16),
    /// Spawns the PTY, then applies its events; dropping it cancels both.
    process: Option<Task<()>>,
    pending_input: VecDeque<Vec<u8>>,
    pending_input_bytes: usize,
    /// The PTY whose input writer is running, if any.
    input_writer: Option<Handle>,
    model: TerminalModel,
    grid_rows: Vec<Entity<TerminalGridRow>>,
    last_grid_cursor: Option<(usize, usize, bool)>,
    focus: FocusHandle,
    bounds: Bounds<Pixels>,
    last_bounds: Option<Bounds<Pixels>>,
    font_size_index: usize,
    selecting: bool,
    selection_kind: SelectionKind,
    selection_anchor: Option<Selection>,
    pressed_mouse_button: Option<MouseButton>,
    marked_text: Option<String>,
    marked_selection_utf16: Option<Range<usize>>,
    cursor_blink_visible: bool,
    /// Input arrived since the last blink tick; the cursor stays visible
    /// for one more tick.
    cursor_blink_paused: bool,
    search_input: Entity<TextInput>,
    search_open: bool,
    search_matches: Vec<SearchMatch>,
    active_search_match: usize,
    scroll_accumulator: LineScrollAccumulator,
    transcript: TerminalTranscript,
    snapshot_path: Option<PathBuf>,
    snapshot_store: Option<Arc<dyn TranscriptStore>>,
    snapshot_loaded: bool,
    /// Output recorded since the last persisted snapshot; a checkpoint is
    /// scheduled while this is set.
    snapshot_dirty: bool,
}

impl TerminalSession {
    /// A session running `launch` through `terminals`. The PTY is sized to
    /// the grid, so `launch.columns` and `launch.rows` are replaced by the
    /// restored snapshot's size (80 x 24 without one). With `snapshot_path`
    /// the transcript is restored from and checkpointed to that file.
    pub fn new(
        terminals: Rc<dyn Terminals>,
        id: TerminalId,
        launch: PtySpec,
        snapshot_path: Option<PathBuf>,
        locale: Locale,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = Self::build_search_input(locale, cx);
        Self::start_cursor_blink(cx);
        let snapshot_store = cx
            .try_global::<crate::TranscriptPersistence>()
            .map(|store| store.0.clone());
        let transcript = TerminalTranscript::new(80, 24, DEFAULT_MAX_TRANSCRIPT_BYTES);
        let mut model = transcript.restore_model(10_000);
        let initial_snapshot = model.snapshot();
        let initial_cursor_visible =
            initial_snapshot.cursor.visible && initial_snapshot.display_offset == 0;
        let grid_rows = initial_snapshot
            .cells
            .iter()
            .enumerate()
            .map(|(row_index, cells)| {
                cx.new(|_cx| TerminalGridRow {
                    row_index,
                    cells: cells.clone(),
                    cursor_column: (initial_cursor_visible
                        && initial_snapshot.cursor.row == row_index)
                        .then_some(initial_snapshot.cursor.column),
                    selection: None,
                    metrics: TerminalMetrics::default(),
                })
            })
            .collect();
        let last_grid_cursor = Some((
            initial_snapshot.cursor.row,
            initial_snapshot.cursor.column,
            initial_cursor_visible,
        ));
        model.take_dirty_rows();
        let mut session = Self {
            id,
            terminals,
            launch,
            title: locale.text(M::TerminalTitle).into(),
            locale,
            status: SessionStatus::Spawning,
            error: None,
            pty: None,
            pty_size: (0, 0),
            process: None,
            pending_input: VecDeque::new(),
            pending_input_bytes: 0,
            input_writer: None,
            model,
            grid_rows,
            last_grid_cursor,
            focus: cx.focus_handle().tab_stop(true),
            bounds: Bounds::default(),
            last_bounds: None,
            font_size_index: DEFAULT_FONT_SIZE_INDEX,
            selecting: false,
            selection_kind: SelectionKind::Simple,
            selection_anchor: None,
            pressed_mouse_button: None,
            marked_text: None,
            marked_selection_utf16: None,
            cursor_blink_visible: true,
            cursor_blink_paused: true,
            search_input,
            search_open: false,
            search_matches: Vec::new(),
            active_search_match: 0,
            scroll_accumulator: LineScrollAccumulator::default(),
            transcript,
            snapshot_path,
            snapshot_store,
            snapshot_loaded: false,
            snapshot_dirty: false,
        };
        cx.on_app_quit(|session, _| {
            let checkpoint = session.persist_snapshot();
            async move {
                let _ = checkpoint.await;
            }
        })
        .detach();
        session.restore_and_start(cx);
        session
    }

    fn restore_and_start(&mut self, cx: &mut Context<Self>) {
        let Some((store, path)) = self.snapshot_store.clone().zip(self.snapshot_path.clone())
        else {
            self.snapshot_loaded = true;
            self.start_process(cx);
            return;
        };
        let restored = store.load(path);
        self.process = Some(cx.spawn(async move |session: WeakEntity<Self>, cx| {
            let transcript = restored.await;
            let _ = session.update(cx, |session, cx| {
                if let Ok(transcript) = transcript {
                    session.model = transcript.restore_model(10_000);
                    session.transcript = transcript;
                    if let Some(bounds) = session.last_bounds {
                        session.resize_to_bounds(bounds, cx);
                    }
                    session.sync_grid_rows(true, cx);
                }
                session.snapshot_loaded = true;
                session.start_process(cx);
                cx.notify();
            });
        }));
    }

    fn build_search_input(locale: Locale, cx: &mut Context<Self>) -> Entity<TextInput> {
        let search_input = TextInput::build(cx, locale.text(M::TerminalFindPlaceholder));
        // The session owns the input, so its callbacks hold the session
        // weakly; a strong handle would keep a closed terminal (and its PTY)
        // alive forever.
        let search_target = cx.weak_entity();
        let submit_target = search_target.clone();
        search_input.update(cx, |input, _cx| {
            input.set_bare(true);
            input.set_on_change(move |query, _window, cx| {
                let _ = search_target.update(cx, |session, cx| session.update_search(query, cx));
            });
            input.set_on_submit(move |_query, _window, cx| {
                let _ = submit_target.update(cx, |session, cx| session.step_search(1, cx));
            });
        });
        search_input
    }

    pub fn set_locale(&mut self, locale: Locale, cx: &mut Context<Self>) {
        if self.locale == locale {
            return;
        }
        self.locale = locale;
        self.title = locale.text(M::TerminalTitle).into();
        self.search_input = Self::build_search_input(locale, cx);
        self.update_search("", cx);
        cx.notify();
    }

    fn start_cursor_blink(cx: &mut Context<Self>) {
        cx.spawn(async move |session: WeakEntity<Self>, cx| loop {
            cx.background_executor().timer(CURSOR_BLINK_INTERVAL).await;
            let Ok(()) = session.update(cx, |session, cx| {
                if std::mem::take(&mut session.cursor_blink_paused) {
                    return;
                }
                session.cursor_blink_visible = !session.cursor_blink_visible;
                cx.notify();
            }) else {
                break;
            };
        })
        .detach();
    }

    /// Keep the cursor solid while the user types: the next blink tick only
    /// clears the pause, so the cursor hides no sooner than one full blink
    /// interval after the last input.
    fn pause_cursor_blink(&mut self) {
        self.cursor_blink_visible = true;
        self.cursor_blink_paused = true;
    }

    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = true;
        let query = self.search_input.read(cx).content().to_owned();
        self.update_search(&query, cx);
        self.search_input.read(cx).focus_handle().focus(window, cx);
        cx.notify();
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = false;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn update_search(&mut self, query: &str, cx: &mut Context<Self>) {
        self.search_matches = self.model.search(query, false);
        self.active_search_match = self
            .active_search_match
            .min(self.search_matches.len().saturating_sub(1));
        self.reveal_active_search_match();
        cx.notify();
    }

    fn step_search(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.search_matches.len();
        if len == 0 {
            return;
        }
        self.active_search_match = if delta >= 0 {
            (self.active_search_match + delta as usize) % len
        } else {
            (self.active_search_match + len - delta.unsigned_abs() % len) % len
        };
        self.reveal_active_search_match();
        cx.notify();
    }

    fn reveal_active_search_match(&mut self) {
        let Some(search_match) = self.search_matches.get(self.active_search_match).copied() else {
            self.model.set_selection(None);
            return;
        };
        let selection = self.model.reveal_search_match(search_match);
        self.model.set_selection(selection);
    }

    fn refresh_search(&mut self, cx: &mut Context<Self>) {
        if self.search_open {
            let query = self.search_input.read(cx).content().to_owned();
            self.update_search(&query, cx);
        }
    }

    fn sync_grid_rows(&mut self, cursor_blink_visible: bool, cx: &mut Context<Self>) {
        let metrics = self.metrics();
        let snapshot = self.model.snapshot();
        let cursor_visible =
            cursor_blink_visible && snapshot.cursor.visible && snapshot.display_offset == 0;
        let cursor = (snapshot.cursor.row, snapshot.cursor.column, cursor_visible);
        let mut dirty = self
            .model
            .take_dirty_rows()
            .into_iter()
            .collect::<BTreeSet<_>>();
        if let Some((previous_row, _, _)) = self.last_grid_cursor {
            dirty.insert(previous_row);
        }
        dirty.insert(cursor.0);

        if self.grid_rows.len() != snapshot.rows {
            dirty.extend(0..snapshot.rows);
            self.grid_rows = snapshot
                .cells
                .iter()
                .enumerate()
                .map(|(row_index, cells)| {
                    cx.new(|_cx| TerminalGridRow {
                        row_index,
                        cells: cells.clone(),
                        cursor_column: (cursor_visible && cursor.0 == row_index)
                            .then_some(cursor.1),
                        selection: self.model.selection(),
                        metrics,
                    })
                })
                .collect();
        } else {
            let selection = self.model.selection();
            for row_index in dirty {
                let Some(cells) = snapshot.cells.get(row_index) else {
                    continue;
                };
                self.grid_rows[row_index].update(cx, |row, cx| {
                    row.cells.clone_from(cells);
                    row.cursor_column =
                        (cursor_visible && cursor.0 == row_index).then_some(cursor.1);
                    row.selection = selection;
                    row.metrics = metrics;
                    cx.notify();
                });
            }
        }
        self.last_grid_cursor = Some(cursor);
    }

    pub fn font_size(&self) -> f32 {
        FONT_SIZES[self.font_size_index]
    }

    fn metrics(&self) -> TerminalMetrics {
        TerminalMetrics::new(self.font_size())
    }

    /// Returns whether the font size changed. Callers should consume the
    /// shortcut even at a limit.
    pub fn zoom_in(&mut self, cx: &mut Context<Self>) -> bool {
        self.set_font_size_index((self.font_size_index + 1).min(FONT_SIZES.len() - 1), cx)
    }

    pub fn zoom_out(&mut self, cx: &mut Context<Self>) -> bool {
        self.set_font_size_index(self.font_size_index.saturating_sub(1), cx)
    }

    pub fn reset_zoom(&mut self, cx: &mut Context<Self>) -> bool {
        self.set_font_size_index(DEFAULT_FONT_SIZE_INDEX, cx)
    }

    fn set_font_size_index(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        if index == self.font_size_index {
            return false;
        }
        self.font_size_index = index;
        self.scroll_accumulator = LineScrollAccumulator::default();
        if let Some(bounds) = self.last_bounds {
            self.resize_to_bounds(bounds, cx);
        }
        // Font metrics invalidate every retained row even if cols/rows did not change.
        self.grid_rows.clear();
        self.sync_grid_rows(self.cursor_blink_visible, cx);
        self.refresh_search(cx);
        cx.notify();
        true
    }

    pub fn id(&self) -> TerminalId {
        self.id
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    /// Close the live PTY, if any, and keep listening: its exit event
    /// still arrives and ends the session's process.
    fn stop(&mut self) {
        self.input_writer = None;
        if let Some(id) = self.pty.take() {
            // Every adapter that spawns PTYs closes at call time, so the
            // future may be dropped here, including from `Drop`.
            drop(self.terminals.close_pty(id));
        }
    }

    /// Close the live PTY and stop listening to it (or cancel its spawn).
    fn close_process(&mut self) {
        self.process = None;
        self.stop();
    }

    /// Closing a terminal tab is intentional and must not leave restorable
    /// history behind. App shutdown simply drops the session and persists it.
    pub fn discard_snapshot(&mut self) {
        if let Some((store, path)) = self.snapshot_store.as_ref().zip(self.snapshot_path.take()) {
            drop(store.discard(path));
        }
    }

    fn persist_snapshot(&self) -> TranscriptFuture<()> {
        if self.snapshot_loaded {
            if let Some((store, path)) =
                self.snapshot_store.as_ref().zip(self.snapshot_path.clone())
            {
                return store.checkpoint(path, self.transcript.clone());
            }
        }
        Box::pin(std::future::ready(Ok(())))
    }

    fn restart(&mut self, cx: &mut Context<Self>) {
        self.close_process();
        let snapshot = self.model.snapshot();
        self.model = TerminalModel::new(snapshot.columns, snapshot.rows, 10_000);
        self.transcript.clear();
        self.transcript
            .resize(snapshot.columns as u16, snapshot.rows as u16);
        self.title = self.locale.text(M::TerminalTitle).into();
        self.pending_input.clear();
        self.pending_input_bytes = 0;
        self.error = None;
        self.snapshot_dirty = false;
        self.snapshot_loaded = true;
        self.start_process(cx);
        cx.notify();
    }

    fn grid_size(&self) -> (u16, u16) {
        let snapshot = self.model.snapshot();
        (snapshot.columns as u16, snapshot.rows as u16)
    }

    /// Spawn the PTY at the current grid size, then apply its events as they
    /// arrive. Events that are already queued are applied together, so a
    /// burst of output costs one grid sync.
    fn start_process(&mut self, cx: &mut Context<Self>) {
        self.status = SessionStatus::Spawning;
        self.pty_size = self.grid_size();
        let spawn = self.terminals.spawn_pty(PtySpec {
            columns: self.pty_size.0,
            rows: self.pty_size.1,
            ..self.launch.clone()
        });
        self.process = Some(cx.spawn(async move |session: WeakEntity<Self>, cx| {
            let mut events = match spawn.await {
                Ok((id, events)) => {
                    if session
                        .update(cx, |session, cx| session.process_ready(id, cx))
                        .is_err()
                    {
                        return;
                    }
                    events
                }
                Err(error) => {
                    let _ = session.update(cx, |session, cx| session.process_failed(error, cx));
                    return;
                }
            };
            while let Some(first) = events.next().await {
                let mut batch = vec![first];
                while let Some(Some(event)) = events.next().now_or_never() {
                    batch.push(event);
                }
                if session
                    .update(cx, |session, cx| session.apply_events(batch, cx))
                    .is_err()
                {
                    return;
                }
            }
            // A stream ends right after its exit event; ending before one
            // means the host lost the PTY.
            let _ = session.update(cx, |session, cx| {
                if session.status == SessionStatus::Ready {
                    session.process_failed(HostError::Disconnected, cx);
                }
            });
        }));
    }

    fn process_ready(&mut self, id: Handle, cx: &mut Context<Self>) {
        self.pty = Some(id);
        self.status = SessionStatus::Ready;
        // The grid may have been resized while the PTY was spawning.
        let size = self.grid_size();
        if size != self.pty_size {
            self.resize_pty(size, cx);
        }
        self.write_pending_input(cx);
        cx.notify();
    }

    /// A failure is final for this process: the PTY is closed and its later
    /// events, its exit included, are ignored until a restart.
    fn process_failed(&mut self, error: HostError, cx: &mut Context<Self>) {
        self.stop();
        self.status = SessionStatus::Failed;
        self.error = Some(error.to_string());
        self.pending_input.clear();
        self.pending_input_bytes = 0;
        cx.notify();
    }

    fn apply_events(&mut self, events: Vec<Result<PtyEvent, HostError>>, cx: &mut Context<Self>) {
        for event in events {
            if self.status == SessionStatus::Failed {
                break;
            }
            match event {
                Ok(PtyEvent::Output(bytes)) => {
                    self.transcript.record(&bytes);
                    self.model.advance(&bytes);
                    if let Some(title) = self.model.title() {
                        self.title = title.to_owned().into();
                    }
                    self.schedule_snapshot_checkpoint(cx);
                }
                Ok(PtyEvent::Exit(code)) => {
                    self.status = SessionStatus::Exited(code);
                    self.pty = None;
                    self.input_writer = None;
                    self.pending_input.clear();
                    self.pending_input_bytes = 0;
                    drop(self.persist_snapshot());
                    self.snapshot_dirty = false;
                }
                Err(error) => {
                    self.process_failed(error, cx);
                    break;
                }
            }
        }
        self.refresh_search(cx);
        cx.notify();
    }

    fn schedule_snapshot_checkpoint(&mut self, cx: &mut Context<Self>) {
        if self.snapshot_path.is_none()
            || self.snapshot_store.is_none()
            || std::mem::replace(&mut self.snapshot_dirty, true)
        {
            return;
        }
        cx.spawn(async move |session: WeakEntity<Self>, cx| {
            cx.background_executor()
                .timer(SNAPSHOT_CHECKPOINT_INTERVAL)
                .await;
            let _ = session.update(cx, |session, _cx| {
                if std::mem::take(&mut session.snapshot_dirty) {
                    drop(session.persist_snapshot());
                }
            });
        })
        .detach();
    }

    /// Queue input for the PTY. Input typed while it spawns is sent once it
    /// is ready; input after it stopped has nowhere to go and is dropped.
    fn write(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        if !matches!(self.status, SessionStatus::Spawning | SessionStatus::Ready) {
            return;
        }
        if self.pending_input_bytes.saturating_add(bytes.len()) > MAX_PENDING_INPUT_BYTES {
            self.error = Some("terminal input backlog exceeded 8 MiB".into());
            cx.notify();
            return;
        }
        self.pending_input.push_back(bytes.to_vec());
        self.pending_input_bytes += bytes.len();
        self.write_pending_input(cx);
    }

    /// Send queued input to the live PTY one chunk at a time, awaiting each
    /// write, so input stays ordered and the host's backpressure holds the
    /// rest here.
    fn write_pending_input(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.pty else {
            return;
        };
        if self.input_writer == Some(id) || self.pending_input.is_empty() {
            return;
        }
        self.input_writer = Some(id);
        cx.spawn(async move |session: WeakEntity<Self>, cx| loop {
            let next = session.update(cx, |session, _cx| session.next_input_write(id));
            let Ok(Some(write)) = next else {
                break;
            };
            if let Err(error) = write.await {
                let _ = session.update(cx, |session, cx| {
                    if session.pty == Some(id) {
                        session.process_failed(error, cx);
                    }
                });
                break;
            }
        })
        .detach();
    }

    /// The write for the next queued chunk, or `None` (ending the writer)
    /// when the queue is empty or `id` is no longer the live PTY.
    fn next_input_write(&mut self, id: Handle) -> Option<HostFuture<()>> {
        if self.pty != Some(id) || self.input_writer != Some(id) {
            return None;
        }
        let Some(bytes) = self.pending_input.pop_front() else {
            self.input_writer = None;
            return None;
        };
        self.pending_input_bytes = self.pending_input_bytes.saturating_sub(bytes.len());
        Some(self.terminals.write_pty(id, bytes))
    }

    fn resize_pty(&mut self, size: (u16, u16), cx: &mut Context<Self>) {
        let Some(id) = self.pty else {
            return;
        };
        self.pty_size = size;
        let resize = self.terminals.resize_pty(id, size.0, size.1);
        cx.spawn(async move |session: WeakEntity<Self>, cx| {
            if let Err(error) = resize.await {
                let _ = session.update(cx, |session, cx| {
                    session.error = Some(error.to_string());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn mouse_report(&self, event: MouseEvent) -> Option<Vec<u8>> {
        let modes = self.model.modes();
        let protocol = if modes.sgr_mouse {
            MouseProtocol::Sgr
        } else if modes.utf8_mouse {
            MouseProtocol::Utf8
        } else {
            MouseProtocol::Normal
        };
        encode_mouse_with_protocol(event, protocol)
    }

    fn resize_to_bounds(&mut self, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        self.bounds = bounds;
        self.last_bounds = Some(bounds);
        let (columns, rows) = grid_size(bounds, self.metrics());
        let snapshot = self.model.snapshot();
        if snapshot.columns == usize::from(columns) && snapshot.rows == usize::from(rows) {
            return;
        }
        self.model.resize(usize::from(columns), usize::from(rows));
        self.transcript.resize(columns, rows);
        self.resize_pty((columns, rows), cx);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.pause_cursor_blink();
        let platform_modifiers = event.keystroke.modifiers;
        let lower = event.keystroke.key.to_ascii_lowercase();
        if platform_modifiers.secondary(cx) && !platform_modifiers.alt {
            let handled = match lower.as_str() {
                "=" | "+" => {
                    self.zoom_in(cx);
                    true
                }
                "-" => {
                    self.zoom_out(cx);
                    true
                }
                "0" => {
                    self.reset_zoom(cx);
                    true
                }
                _ => false,
            };
            if handled {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        if platform_modifiers.secondary(cx) && lower == "f" {
            self.open_search(window, cx);
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if self.search_open && self.search_input.read(cx).focus_handle().is_focused(window) {
            if lower == "escape" {
                self.close_search(window, cx);
                window.prevent_default();
                cx.stop_propagation();
            } else if platform_modifiers.secondary(cx) && lower == "g" {
                self.step_search(if platform_modifiers.shift { -1 } else { 1 }, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if platform_modifiers.shift
            && !platform_modifiers.platform
            && !platform_modifiers.control
            && !platform_modifiers.alt
        {
            let snapshot = self.model.snapshot();
            let handled = match lower.as_str() {
                "pageup" => {
                    self.model
                        .scroll_display(snapshot.rows.saturating_sub(1) as isize);
                    true
                }
                "pagedown" => {
                    self.model
                        .scroll_display(-(snapshot.rows.saturating_sub(1) as isize));
                    true
                }
                "home" => {
                    self.model.scroll_display(snapshot.scrollback_len as isize);
                    true
                }
                "end" => {
                    self.model.scroll_to_bottom();
                    true
                }
                _ => false,
            };
            if handled {
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        if platform_modifiers.secondary(cx) && lower == "v" {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let bytes = encode_paste(&text, self.model.modes().bracketed_paste);
                self.write(&bytes, cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if platform_modifiers.secondary(cx) && lower == "c" {
            if let Some(text) = self.model.selected_text().filter(|text| !text.is_empty()) {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            } else if platform_modifiers.control {
                self.write(b"\x03", cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if platform_modifiers.platform {
            return;
        }
        let Some(key) = terminal_key(&lower, event.keystroke.key_char.as_deref()) else {
            return;
        };
        if matches!(key, Key::Character(_))
            && !platform_modifiers.control
            && !platform_modifiers.alt
        {
            // Printable text, including IME commits, is delivered through the
            // platform InputHandler installed during paint.
            return;
        }
        let modifiers = Modifiers {
            shift: platform_modifiers.shift,
            alt: platform_modifiers.alt,
            control: platform_modifiers.control,
            command: platform_modifiers.platform,
        };
        let bytes = encode_key(&key, modifiers, self.model.modes().application_cursor);
        if !bytes.is_empty() {
            self.model.set_selection(None);
            self.model.scroll_to_bottom();
            self.write(&bytes, cx);
            window.prevent_default();
            cx.stop_propagation();
        }
    }

    fn on_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let line_height = self.metrics().line_height;
        let delta = event.delta.pixel_delta(px(line_height));
        let rows =
            self.scroll_accumulator
                .consume(f32::from(delta.y), line_height, event.touch_phase);
        if rows == 0 {
            return;
        }
        if self.model.modes().mouse_tracking {
            let Some((row, column)) = self.grid_position(event.position) else {
                return;
            };
            let kind = if rows > 0 {
                MouseEventKind::WheelUp
            } else {
                MouseEventKind::WheelDown
            };
            for _ in 0..rows.unsigned_abs() {
                let Some(bytes) = self.mouse_report(MouseEvent {
                    kind,
                    button: MouseButton::Left,
                    column: column as u16,
                    row: row as u16,
                    modifiers: Modifiers::default(),
                }) else {
                    break;
                };
                self.write(&bytes, cx);
            }
        } else if self.model.modes().alternate_screen {
            let key = if rows > 0 { Key::Up } else { Key::Down };
            let bytes = encode_key(&key, Modifiers::default(), true);
            for _ in 0..rows.unsigned_abs() {
                self.write(&bytes, cx);
            }
        } else {
            self.model.scroll_display(rows);
            cx.notify();
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pause_cursor_blink();
        self.focus.focus(window, cx);
        let Some((row, column)) = self.grid_position(event.position) else {
            return;
        };
        let button = terminal_mouse_button(event.button);
        if self.model.modes().mouse_tracking && !event.modifiers.shift {
            self.pressed_mouse_button = Some(button);
            let bytes = self.mouse_report(MouseEvent {
                kind: MouseEventKind::Press,
                button,
                column: column as u16,
                row: row as u16,
                modifiers: terminal_modifiers(event.modifiers),
            });
            if let Some(bytes) = bytes {
                self.write(&bytes, cx);
            }
        } else {
            self.selecting = true;
            let (kind, selection) = match event.click_count {
                2 => (
                    SelectionKind::Word,
                    self.model.word_selection_at(row, column),
                ),
                3 => (SelectionKind::Line, self.model.line_selection_at(row)),
                _ if event.modifiers.shift => {
                    let selection = self.model.selection().map(|selection| Selection {
                        start: selection.start,
                        end: (row, column),
                    });
                    (SelectionKind::Simple, selection)
                }
                _ => (
                    SelectionKind::Simple,
                    Some(Selection {
                        start: (row, column),
                        end: (row, column),
                    }),
                ),
            };
            self.selection_kind = kind;
            self.selection_anchor = selection;
            self.model.set_selection(selection);
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((row, column)) = self.grid_position(event.position) else {
            return;
        };
        if self.model.modes().mouse_tracking && self.model.modes().mouse_motion {
            if let Some(button) = self.pressed_mouse_button.or_else(|| {
                self.model
                    .modes()
                    .mouse_any_motion
                    .then_some(MouseButton::None)
            }) {
                let bytes = self.mouse_report(MouseEvent {
                    kind: MouseEventKind::Move,
                    button,
                    column: column as u16,
                    row: row as u16,
                    modifiers: terminal_modifiers(event.modifiers),
                });
                if let Some(bytes) = bytes {
                    self.write(&bytes, cx);
                }
            }
            return;
        }
        if !self.selecting {
            return;
        }
        if let Some(anchor) = self.selection_anchor {
            let target = match self.selection_kind {
                SelectionKind::Simple => Some(Selection {
                    start: (row, column),
                    end: (row, column),
                }),
                SelectionKind::Word => self.model.word_selection_at(row, column),
                SelectionKind::Line => self.model.line_selection_at(row),
            };
            if let Some(target) = target {
                let selection = if target.start < anchor.start {
                    Selection {
                        start: anchor.end,
                        end: target.start,
                    }
                } else {
                    Selection {
                        start: anchor.start,
                        end: target.end,
                    }
                };
                self.model.set_selection(Some(selection));
            }
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.model.modes().mouse_tracking {
            if let Some((row, column)) = self.grid_position(event.position) {
                let bytes = self.mouse_report(MouseEvent {
                    kind: MouseEventKind::Release,
                    button: self
                        .pressed_mouse_button
                        .unwrap_or_else(|| terminal_mouse_button(event.button)),
                    column: column as u16,
                    row: row as u16,
                    modifiers: terminal_modifiers(event.modifiers),
                });
                if let Some(bytes) = bytes {
                    self.write(&bytes, cx);
                }
            }
        }
        self.pressed_mouse_button = None;
        self.selecting = false;
    }

    fn grid_position(&self, position: gpui::Point<Pixels>) -> Option<(usize, usize)> {
        let x = f32::from(position.x - self.bounds.origin.x) - GRID_PADDING;
        let y = f32::from(position.y - self.bounds.origin.y) - GRID_PADDING;
        if x < 0.0 || y < 0.0 {
            return None;
        }
        let snapshot = self.model.snapshot();
        let column = (x / self.metrics().cell_width).floor() as usize;
        let row = (y / self.metrics().line_height).floor() as usize;
        (row < snapshot.rows && column < snapshot.columns).then_some((row, column))
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        drop(self.persist_snapshot());
        self.close_process();
    }
}

impl Focusable for TerminalSession {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TerminalSession {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cursor_blink_visible = !self.focus.is_focused(window)
            || self.model.modes().alternate_screen
            || self.cursor_blink_visible;
        self.sync_grid_rows(cursor_blink_visible, cx);
        let mut snapshot = self.model.snapshot();
        if self.focus.is_focused(window)
            && !snapshot.modes.alternate_screen
            && !self.cursor_blink_visible
        {
            snapshot.cursor.visible = false;
        }
        let terminal = cx.entity();
        let input_terminal = terminal.clone();
        let marked_text = self.marked_text.clone();
        let status = match self.status {
            SessionStatus::Spawning => self.locale.text(M::TerminalStarting).to_owned(),
            SessionStatus::Ready => self.locale.text(M::TerminalReady).to_owned(),
            SessionStatus::Exited(Some(code)) => {
                format!("{} {code}", self.locale.text(M::TerminalExited))
            }
            SessionStatus::Exited(None) => self.locale.text(M::TerminalExited).into(),
            SessionStatus::Failed => self.locale.text(M::TerminalError).into(),
        };
        let ready = matches!(self.status, SessionStatus::Ready);
        let search_count = self.search_matches.len();
        let search_position = (search_count > 0).then_some(self.active_search_match + 1);
        let action = match self.status {
            SessionStatus::Ready => Some(
                div()
                    .id(("terminal-stop", self.id.0.as_u128() as u64))
                    .px(px(7.0))
                    .py(px(3.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .text_size(px(10.5))
                    .text_color(rgb(0xA9AFBA))
                    .hover(|style| style.bg(rgb(0x272A30)).text_color(rgb(0xF2F4F8)))
                    .on_click(cx.listener(|session, event: &ClickEvent, _window, cx| {
                        if event.standard_click() {
                            session.stop();
                            cx.notify();
                        }
                    }))
                    .child(self.locale.text(M::TerminalStop))
                    .into_any_element(),
            ),
            SessionStatus::Exited(_) | SessionStatus::Failed => Some(
                div()
                    .id(("terminal-restart", self.id.0.as_u128() as u64))
                    .px(px(7.0))
                    .py(px(3.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .text_size(px(10.5))
                    .text_color(rgb(0xA9AFBA))
                    .hover(|style| style.bg(rgb(0x272A30)).text_color(rgb(0xF2F4F8)))
                    .on_click(cx.listener(|session, event: &ClickEvent, _window, cx| {
                        if event.standard_click() {
                            session.restart(cx);
                        }
                    }))
                    .child(self.locale.text(M::TerminalRestart))
                    .into_any_element(),
            ),
            SessionStatus::Spawning => None,
        };
        let metrics = self.metrics();
        div()
            .id(SharedString::from(format!(
                "terminal-session-{}",
                self.id.0
            )))
            .key_context("Terminal")
            .track_focus(&self.focus)
            .size_full()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .bg(rgb(0x14161A))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_mouse_down(GpuiMouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(GpuiMouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_down(GpuiMouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(GpuiMouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up(GpuiMouseButton::Middle, cx.listener(Self::on_mouse_up))
            .on_mouse_up(GpuiMouseButton::Right, cx.listener(Self::on_mouse_up))
            .child(header(self.title.clone(), status, ready, action))
            .child(
                div()
                    .relative()
                    .min_h_0()
                    .flex_1()
                    .overflow_hidden()
                    .p(px(GRID_PADDING))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .children(self.grid_rows.iter().cloned()),
                    )
                    .children(terminal_scrollbar(&snapshot, self.bounds))
                    .when_some(marked_text, |grid, text| {
                        grid.child(
                            div()
                                .absolute()
                                .left(px(GRID_PADDING
                                    + snapshot.cursor.column as f32 * metrics.cell_width))
                                .top(px(
                                    GRID_PADDING + snapshot.cursor.row as f32 * metrics.line_height
                                ))
                                .h(px(metrics.line_height))
                                .px(px(1.0))
                                .font_family(crate::terminal_element::TERMINAL_FONT)
                                .text_size(px(metrics.font_size))
                                .text_color(rgb(0xF2F4F8))
                                .bg(rgb(0x36577A))
                                .underline()
                                .child(text),
                        )
                    })
                    .child(
                        canvas(
                            move |bounds, _window, cx| {
                                let terminal = terminal.clone();
                                cx.defer(move |cx| {
                                    terminal.update(cx, |terminal, cx| {
                                        terminal.resize_to_bounds(bounds, cx)
                                    });
                                });
                            },
                            move |bounds, _, window, cx| {
                                let session = input_terminal.read(cx);
                                let snapshot = session.model.snapshot();
                                let cursor_bounds = Bounds::new(
                                    gpui::point(
                                        bounds.origin.x
                                            + px(GRID_PADDING
                                                + snapshot.cursor.column as f32
                                                    * metrics.cell_width),
                                        bounds.origin.y
                                            + px(GRID_PADDING
                                                + snapshot.cursor.row as f32 * metrics.line_height),
                                    ),
                                    size(px(metrics.cell_width), px(metrics.line_height)),
                                );
                                window.handle_input(
                                    &session.focus,
                                    TerminalInputHandler {
                                        terminal: input_terminal.clone(),
                                        cursor_bounds,
                                    },
                                    cx,
                                );
                            },
                        )
                        .absolute()
                        .inset_0(),
                    ),
            )
            .when(self.search_open, |pane| {
                pane.child(
                    div()
                        .id("terminal-search-field")
                        .track_focus(&self.search_input.read(cx).focus_handle())
                        .when_some(cx.try_global::<crate::InputFocusStyle>(), |field, style| {
                            field.focus(style.0)
                        })
                        .absolute()
                        .top(px(44.0))
                        .right(px(10.0))
                        .w(px(330.0))
                        .h(px(36.0))
                        .px(px(9.0))
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(rgb(0x363A43))
                        .bg(rgb(0x202329))
                        .shadow_md()
                        .child(div().min_w_0().flex_1().child(self.search_input.clone()))
                        .child(
                            div()
                                .w(px(54.0))
                                .text_size(px(10.0))
                                .text_color(rgb(0x9299A5))
                                .child(match search_position {
                                    Some(position) => format!("{position}/{search_count}"),
                                    None => self.locale.text(M::TerminalNoResults).into(),
                                }),
                        )
                        .child(search_button(
                            ("terminal-search-prev", self.id.0.as_u128() as u64),
                            "↑",
                            cx.listener(|session, event: &ClickEvent, _window, cx| {
                                if event.standard_click() {
                                    session.step_search(-1, cx);
                                }
                            }),
                        ))
                        .child(search_button(
                            ("terminal-search-next", self.id.0.as_u128() as u64),
                            "↓",
                            cx.listener(|session, event: &ClickEvent, _window, cx| {
                                if event.standard_click() {
                                    session.step_search(1, cx);
                                }
                            }),
                        ))
                        .child(search_button(
                            ("terminal-search-close", self.id.0.as_u128() as u64),
                            "×",
                            cx.listener(|session, event: &ClickEvent, window, cx| {
                                if event.standard_click() {
                                    session.close_search(window, cx);
                                }
                            }),
                        )),
                )
            })
            .when_some(self.error.clone(), |pane, error| {
                pane.child(
                    div()
                        .absolute()
                        .bottom(px(8.0))
                        .right(px(8.0))
                        .max_w(px(520.0))
                        .px(px(8.0))
                        .py(px(5.0))
                        .rounded(px(5.0))
                        .bg(rgb(0x3A2024))
                        .text_size(px(11.0))
                        .text_color(rgb(0xF3A8AF))
                        .child(error),
                )
            })
    }
}

fn search_button(
    id: (&'static str, u64),
    label: &'static str,
    listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .size(px(22.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .text_size(px(13.0))
        .text_color(rgb(0xB8BEC8))
        .hover(|style| style.bg(rgb(0x30343C)).text_color(rgb(0xF2F4F8)))
        .on_click(listener)
        .child(label)
        .into_any_element()
}

fn terminal_scrollbar(
    snapshot: &terminal_core::GridSnapshot,
    bounds: Bounds<Pixels>,
) -> Option<AnyElement> {
    if snapshot.scrollback_len == 0 {
        return None;
    }
    let track_height = (f32::from(bounds.size.height) - ui_core::SCROLLBAR_PADDING * 2.0).max(0.0);
    if track_height < 24.0 {
        return None;
    }
    let total_lines = snapshot.scrollback_len + snapshot.rows;
    let scroll_offset = snapshot
        .scrollback_len
        .saturating_sub(snapshot.display_offset) as f32;
    let thumb = ui_core::scrollbar_thumb(
        snapshot.rows as f32,
        total_lines as f32,
        scroll_offset,
        track_height,
        ui_core::SCROLLBAR_MIN_THUMB,
    )?;
    let top = ui_core::SCROLLBAR_PADDING + thumb.offset;
    Some(
        div()
            .absolute()
            .right(px(3.0))
            .top(px(top))
            .w(px(5.0))
            .h(px(thumb.length))
            .rounded(px(2.5))
            .bg(rgb(0x555B66))
            .opacity(0.72)
            .into_any_element(),
    )
}

fn terminal_modifiers(modifiers: gpui::Modifiers) -> Modifiers {
    Modifiers {
        shift: modifiers.shift,
        alt: modifiers.alt,
        control: modifiers.control,
        command: modifiers.platform,
    }
}

fn terminal_mouse_button(button: GpuiMouseButton) -> MouseButton {
    match button {
        GpuiMouseButton::Left => MouseButton::Left,
        GpuiMouseButton::Middle => MouseButton::Middle,
        GpuiMouseButton::Right => MouseButton::Right,
        _ => MouseButton::Left,
    }
}

struct TerminalInputHandler {
    terminal: Entity<TerminalSession>,
    cursor_bounds: Bounds<Pixels>,
}

impl InputHandler for TerminalInputHandler {
    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        let terminal = self.terminal.read(cx);
        if terminal.model.modes().alternate_screen {
            None
        } else {
            Some(UTF16Selection {
                range: terminal.marked_selection_utf16.clone().unwrap_or(0..0),
                reversed: false,
            })
        }
    }

    fn marked_text_range(&mut self, _window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.terminal
            .read(cx)
            .marked_text
            .as_ref()
            .map(|text| 0..text.encode_utf16().count())
    }

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        let terminal = self.terminal.read(cx);
        let marked_text = terminal.marked_text.as_deref()?;
        utf16_substring(marked_text, range_utf16, adjusted_range)
    }

    fn replace_text_in_range(
        &mut self,
        _replacement_range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut App,
    ) {
        self.terminal.update(cx, |terminal, cx| {
            terminal.marked_text = None;
            terminal.marked_selection_utf16 = None;
            terminal.model.scroll_to_bottom();
            terminal.write(text.as_bytes(), cx);
            cx.notify();
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut App,
    ) {
        self.terminal.update(cx, |terminal, cx| {
            terminal.marked_text = (!new_text.is_empty()).then(|| new_text.to_owned());
            terminal.marked_selection_utf16 = terminal.marked_text.as_ref().map(|text| {
                let length = text.encode_utf16().count();
                let range = new_selected_range.clone().unwrap_or(length..length);
                range.start.min(length)..range.end.min(length)
            });
            cx.notify();
        });
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut App) {
        self.terminal.update(cx, |terminal, cx| {
            if let Some(committed_text) = terminal.marked_text.take() {
                terminal.model.scroll_to_bottom();
                terminal.write(committed_text.as_bytes(), cx);
            }
            terminal.marked_selection_utf16 = None;
            cx.notify();
        });
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        let mut bounds = self.cursor_bounds;
        let metrics = self.terminal.read(cx).metrics();
        bounds.origin.x += px(metrics.cell_width * range_utf16.start as f32);
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<usize> {
        None
    }

    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }
}

fn terminal_key(key: &str, key_char: Option<&str>) -> Option<Key> {
    let special = match key {
        "enter" | "return" => Some(Key::Enter),
        "backspace" => Some(Key::Backspace),
        "tab" => Some(Key::Tab),
        "escape" => Some(Key::Escape),
        "up" | "arrowup" => Some(Key::Up),
        "down" | "arrowdown" => Some(Key::Down),
        "left" | "arrowleft" => Some(Key::Left),
        "right" | "arrowright" => Some(Key::Right),
        "home" => Some(Key::Home),
        "end" => Some(Key::End),
        "pageup" => Some(Key::PageUp),
        "pagedown" => Some(Key::PageDown),
        "insert" => Some(Key::Insert),
        "delete" => Some(Key::Delete),
        _ => key
            .strip_prefix('f')
            .and_then(|number| number.parse().ok())
            .map(Key::Function),
    };
    special.or_else(|| {
        key_char
            .filter(|character| !character.is_empty())
            .map(|character| Key::Character(character.to_owned()))
    })
}

fn utf16_substring(
    text: &str,
    requested: Range<usize>,
    adjusted: &mut Option<Range<usize>>,
) -> Option<String> {
    let utf16 = text.encode_utf16().collect::<Vec<_>>();
    let start = requested.start.min(utf16.len());
    let end = requested.end.max(start).min(utf16.len());
    adjusted.replace(start..end);
    String::from_utf16(&utf16[start..end]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal_element::{CELL_WIDTH, LINE_HEIGHT};

    #[test]
    fn terminal_scroll_accumulates_sub_line_trackpad_deltas() {
        let mut scroll = LineScrollAccumulator::default();
        assert_eq!(scroll.consume(5.0, 20.0, TouchPhase::Started), 0);
        assert_eq!(scroll.consume(5.0, 20.0, TouchPhase::Moved), 0);
        assert_eq!(scroll.consume(5.0, 20.0, TouchPhase::Moved), 0);
        assert_eq!(scroll.consume(5.0, 20.0, TouchPhase::Moved), 1);
    }

    #[test]
    fn terminal_scroll_preserves_reversal_and_resets_between_gestures() {
        let mut scroll = LineScrollAccumulator::default();
        assert_eq!(scroll.consume(15.0, 20.0, TouchPhase::Moved), 0);
        assert_eq!(scroll.consume(-20.0, 20.0, TouchPhase::Moved), 0);
        assert_eq!(scroll.consume(-15.0, 20.0, TouchPhase::Moved), -1);

        assert_eq!(scroll.consume(15.0, 20.0, TouchPhase::Moved), 0);
        assert_eq!(scroll.consume(5.0, 20.0, TouchPhase::Ended), 1);
        assert_eq!(scroll.consume(5.0, 20.0, TouchPhase::Moved), 0);
    }

    #[test]
    fn gpui_key_names_map_to_terminal_keys() {
        assert_eq!(terminal_key("arrowup", None), Some(Key::Up));
        assert_eq!(terminal_key("f12", None), Some(Key::Function(12)));
        assert_eq!(
            terminal_key("a", Some("あ")),
            Some(Key::Character("あ".into()))
        );
    }

    #[test]
    fn ime_text_queries_use_utf16_offsets_and_preserve_surrogate_pairs() {
        let mut adjusted = None;
        assert_eq!(
            utf16_substring("A界😀B", 1..4, &mut adjusted).as_deref(),
            Some("界😀")
        );
        assert_eq!(adjusted, Some(1..4));

        let mut clamped = None;
        assert_eq!(
            utf16_substring("日本語", 0..99, &mut clamped).as_deref(),
            Some("日本語")
        );
        assert_eq!(clamped, Some(0..3));
    }

    /// The session against a scripted host: spawns complete when the test
    /// says so, and every call is recorded in order.
    mod process {
        use std::cell::RefCell;

        use futures::channel::{mpsc, oneshot};
        use gpui::{point, TestAppContext};
        use ui_core::host::HostStream;

        use super::*;

        type SpawnReply = Result<(Handle, HostStream<PtyEvent>), HostError>;

        #[derive(Debug, Clone, PartialEq, Eq)]
        enum Call {
            Spawn(PtySpec),
            Write(Handle, Vec<u8>),
            Resize(Handle, u16, u16),
            Close(Handle),
        }

        #[derive(Default)]
        struct ScriptedTerminals {
            calls: RefCell<Vec<Call>>,
            spawns: RefCell<VecDeque<oneshot::Sender<SpawnReply>>>,
        }

        type EventSender = mpsc::UnboundedSender<Result<PtyEvent, HostError>>;

        impl ScriptedTerminals {
            fn calls(&self) -> Vec<Call> {
                self.calls.borrow().clone()
            }

            /// Complete the oldest pending spawn with `id`; the returned
            /// sender feeds its event stream.
            fn complete_spawn(&self, id: Handle) -> EventSender {
                let (sender, events) = mpsc::unbounded();
                self.spawns
                    .borrow_mut()
                    .pop_front()
                    .expect("a spawn is pending")
                    .send(Ok((id, Box::pin(events))))
                    .unwrap_or_else(|_| panic!("the spawn was cancelled"));
                sender
            }

            fn fail_spawn(&self, error: HostError) {
                let _ = self
                    .spawns
                    .borrow_mut()
                    .pop_front()
                    .expect("a spawn is pending")
                    .send(Err(error));
            }
        }

        impl Terminals for ScriptedTerminals {
            fn spawn_pty(&self, spec: PtySpec) -> HostFuture<(Handle, HostStream<PtyEvent>)> {
                self.calls.borrow_mut().push(Call::Spawn(spec));
                let (sender, reply) = oneshot::channel();
                self.spawns.borrow_mut().push_back(sender);
                Box::pin(async move { reply.await.map_err(|_| HostError::Cancelled)? })
            }
            fn write_pty(&self, id: Handle, bytes: Vec<u8>) -> HostFuture<()> {
                self.calls.borrow_mut().push(Call::Write(id, bytes));
                Box::pin(std::future::ready(Ok(())))
            }
            fn resize_pty(&self, id: Handle, columns: u16, rows: u16) -> HostFuture<()> {
                self.calls
                    .borrow_mut()
                    .push(Call::Resize(id, columns, rows));
                Box::pin(std::future::ready(Ok(())))
            }
            fn close_pty(&self, id: Handle) -> HostFuture<()> {
                self.calls.borrow_mut().push(Call::Close(id));
                Box::pin(std::future::ready(Ok(())))
            }
        }

        fn launch() -> PtySpec {
            PtySpec {
                cwd: "/work".into(),
                executable: None,
                args: Vec::new(),
                environment: vec![("KEY".into(), "value".into())],
                columns: 0,
                rows: 0,
                login_shell: true,
            }
        }

        fn session(
            terminals: &Rc<ScriptedTerminals>,
            cx: &mut TestAppContext,
        ) -> Entity<TerminalSession> {
            let terminals: Rc<dyn Terminals> = terminals.clone();
            let session = cx.new(|cx| {
                TerminalSession::new(terminals, TerminalId::new(), launch(), None, Locale::En, cx)
            });
            cx.run_until_parked();
            session
        }

        fn bounds_for(columns: u16, rows: u16) -> Bounds<Pixels> {
            Bounds::new(
                point(px(0.0), px(0.0)),
                size(
                    px(f32::from(columns) * CELL_WIDTH + GRID_PADDING * 2.0),
                    px(f32::from(rows) * LINE_HEIGHT + GRID_PADDING * 2.0),
                ),
            )
        }

        fn grid_text(session: &Entity<TerminalSession>, cx: &mut TestAppContext) -> String {
            session.read_with(cx, |session, _| {
                session
                    .model
                    .snapshot()
                    .cells
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|cell| cell.text.as_str())
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        }

        #[gpui::test]
        fn restores_through_the_host_before_spawning_and_emits_transcripts(
            cx: &mut TestAppContext,
        ) {
            use std::sync::{Arc, Mutex};
            use terminal_core::transcript::{TranscriptFuture, TranscriptStore};
            struct Store {
                restore: Mutex<Option<oneshot::Receiver<std::io::Result<TerminalTranscript>>>>,
                writes: Mutex<Vec<TerminalTranscript>>,
                discarded: Mutex<bool>,
            }
            impl TranscriptStore for Store {
                fn load(&self, _: PathBuf) -> TranscriptFuture<TerminalTranscript> {
                    let reply = self.restore.lock().unwrap().take().unwrap();
                    Box::pin(async move { reply.await.unwrap() })
                }
                fn checkpoint(
                    &self,
                    _: PathBuf,
                    transcript: TerminalTranscript,
                ) -> TranscriptFuture<()> {
                    self.writes.lock().unwrap().push(transcript);
                    Box::pin(std::future::ready(Ok(())))
                }
                fn discard(&self, _: PathBuf) -> TranscriptFuture<()> {
                    *self.discarded.lock().unwrap() = true;
                    Box::pin(std::future::ready(Ok(())))
                }
            }
            let (sender, restore) = oneshot::channel();
            let store = Arc::new(Store {
                restore: Mutex::new(Some(restore)),
                writes: Mutex::new(Vec::new()),
                discarded: Mutex::new(false),
            });
            cx.update(|cx| cx.set_global(crate::TranscriptPersistence(store.clone())));
            let terminals = Rc::new(ScriptedTerminals::default());
            let session = cx.new(|cx| {
                TerminalSession::new(
                    terminals.clone(),
                    TerminalId::new(),
                    launch(),
                    Some(PathBuf::from("/host/opaque.term")),
                    Locale::En,
                    cx,
                )
            });
            cx.run_until_parked();
            assert!(
                terminals.calls().is_empty(),
                "restoration must not block the UI or race PTY output"
            );
            let mut transcript = TerminalTranscript::new(93, 27, DEFAULT_MAX_TRANSCRIPT_BYTES);
            transcript.record(b"retained output");
            sender.send(Ok(transcript)).unwrap();
            cx.run_until_parked();
            assert!(grid_text(&session, cx).contains("retained output"));
            assert!(
                matches!(&terminals.calls()[0], Call::Spawn(spec) if spec.columns == 93 && spec.rows == 27)
            );
            let events = terminals.complete_spawn(Handle(4));
            events
                .unbounded_send(Ok(PtyEvent::Output(b"new output".to_vec())))
                .unwrap();
            cx.run_until_parked();
            session.update(cx, |session, _| {
                drop(session.persist_snapshot());
                session.discard_snapshot();
            });
            assert!(!store.writes.lock().unwrap().is_empty());
            assert!(*store.discarded.lock().unwrap());
            let before = store.writes.lock().unwrap().len();
            drop(session);
            cx.run_until_parked();
            assert_eq!(
                store.writes.lock().unwrap().len(),
                before,
                "discarded tabs cannot resurrect snapshots on drop"
            );
        }

        #[gpui::test]
        fn spawns_the_launch_at_the_grid_size_and_sends_input_typed_while_spawning_in_order(
            cx: &mut TestAppContext,
        ) {
            let terminals = Rc::new(ScriptedTerminals::default());
            let session = session(&terminals, cx);
            assert_eq!(
                terminals.calls(),
                vec![Call::Spawn(PtySpec {
                    columns: 80,
                    rows: 24,
                    ..launch()
                })]
            );

            session.update(cx, |session, cx| {
                session.write(b"ls", cx);
                session.write(b"\r", cx);
            });
            let _events = terminals.complete_spawn(Handle(7));
            cx.run_until_parked();

            assert_eq!(
                terminals.calls()[1..],
                [
                    Call::Write(Handle(7), b"ls".to_vec()),
                    Call::Write(Handle(7), b"\r".to_vec()),
                ]
            );
            session.read_with(cx, |session, _| {
                assert_eq!(session.status, SessionStatus::Ready);
                assert_eq!(session.pending_input_bytes, 0);
            });
        }

        #[gpui::test]
        fn zoom_steps_resize_grid_transcript_and_pty_and_rebuild_rows(cx: &mut TestAppContext) {
            let terminals = Rc::new(ScriptedTerminals::default());
            let session = session(&terminals, cx);
            let _events = terminals.complete_spawn(Handle(11));
            cx.run_until_parked();
            session.update(cx, |session, cx| {
                session.resize_to_bounds(bounds_for(100, 30), cx);
                let old_row = session.grid_rows[0].clone();
                assert_eq!(session.font_size(), 12.5);
                assert!(session.zoom_in(cx));
                assert_eq!(session.font_size(), 14.0);
                let snapshot = session.model.snapshot();
                assert_eq!((snapshot.columns, snapshot.rows), (89, 26));
                let restored = session.transcript.restore_model(10_000).snapshot();
                assert_eq!((restored.columns, restored.rows), (89, 26));
                assert_ne!(session.grid_rows[0].entity_id(), old_row.entity_id());
                assert!(session
                    .grid_rows
                    .iter()
                    .all(|row| row.read(cx).metrics.font_size == 14.0));
                assert!(session.zoom_out(cx));
                assert_eq!(session.font_size(), 12.5);
                let snapshot = session.model.snapshot();
                assert_eq!((snapshot.columns, snapshot.rows), (100, 30));
                assert!(!session.reset_zoom(cx));
                assert!(session.zoom_in(cx));
                assert!(session.reset_zoom(cx));
                assert_eq!(session.font_size(), 12.5);
                assert_eq!(session.transcript.dimensions(), (100, 30));
            });
            cx.run_until_parked();
            assert_eq!(
                terminals.calls()[1..],
                [
                    Call::Resize(Handle(11), 100, 30),
                    Call::Resize(Handle(11), 89, 26),
                    Call::Resize(Handle(11), 100, 30),
                    Call::Resize(Handle(11), 89, 26),
                    Call::Resize(Handle(11), 100, 30),
                ]
            );
        }

        #[gpui::test]
        fn zoom_limits_and_reset_work_before_layout_without_resizing_the_pty(
            cx: &mut TestAppContext,
        ) {
            let terminals = Rc::new(ScriptedTerminals::default());
            let session = session(&terminals, cx);
            session.update(cx, |session, cx| {
                for &expected in &FONT_SIZES[3..] {
                    assert!(session.zoom_in(cx));
                    assert_eq!(session.font_size(), expected);
                }
                assert!(!session.zoom_in(cx));
                for &expected in FONT_SIZES[..FONT_SIZES.len() - 1].iter().rev() {
                    assert!(session.zoom_out(cx));
                    assert_eq!(session.font_size(), expected);
                }
                assert!(!session.zoom_out(cx));
                assert!(session.reset_zoom(cx));
                assert_eq!(session.font_size(), 12.5);
                assert!(!session.reset_zoom(cx));
                let snapshot = session.model.snapshot();
                assert_eq!((snapshot.columns, snapshot.rows), (80, 24));
            });
            assert_eq!(terminals.calls().len(), 1);
        }

        #[gpui::test]
        fn zoom_rebuilds_rows_even_when_grid_dimensions_are_unchanged(cx: &mut TestAppContext) {
            let terminals = Rc::new(ScriptedTerminals::default());
            let session = session(&terminals, cx);
            session.update(cx, |session, cx| {
                session.resize_to_bounds(bounds_for(1, 1), cx);
                session.sync_grid_rows(true, cx);
                let old_row = session.grid_rows[0].clone();
                assert!(session.zoom_in(cx));
                let snapshot = session.model.snapshot();
                assert_eq!((snapshot.columns, snapshot.rows), (1, 1));
                assert_ne!(session.grid_rows[0].entity_id(), old_row.entity_id());
                assert_eq!(session.grid_rows[0].read(cx).metrics.font_size, 14.0);
            });
        }

        #[gpui::test]
        fn zoom_while_spawning_reaches_the_pty_when_it_becomes_ready(cx: &mut TestAppContext) {
            let terminals = Rc::new(ScriptedTerminals::default());
            let session = session(&terminals, cx);
            session.update(cx, |session, cx| {
                session.resize_to_bounds(bounds_for(100, 30), cx);
                session.zoom_in(cx);
            });
            let _events = terminals.complete_spawn(Handle(12));
            cx.run_until_parked();
            assert_eq!(terminals.calls()[1..], [Call::Resize(Handle(12), 89, 26)]);
        }

        #[gpui::test]
        fn a_grid_resized_while_spawning_resizes_the_pty_once_it_is_ready(cx: &mut TestAppContext) {
            let terminals = Rc::new(ScriptedTerminals::default());
            let session = session(&terminals, cx);
            session.update(cx, |session, cx| {
                session.resize_to_bounds(bounds_for(100, 30), cx)
            });
            let _events = terminals.complete_spawn(Handle(1));
            cx.run_until_parked();
            session.update(cx, |session, cx| {
                session.resize_to_bounds(bounds_for(90, 20), cx)
            });
            cx.run_until_parked();

            assert_eq!(
                terminals.calls()[1..],
                [
                    Call::Resize(Handle(1), 100, 30),
                    Call::Resize(Handle(1), 90, 20)
                ]
            );
        }

        #[gpui::test]
        fn output_drives_the_grid_and_the_exit_ends_the_process(cx: &mut TestAppContext) {
            let terminals = Rc::new(ScriptedTerminals::default());
            let session = session(&terminals, cx);
            let events = terminals.complete_spawn(Handle(3));
            events
                .unbounded_send(Ok(PtyEvent::Output(b"\x1b]0;build\x07hello".to_vec())))
                .unwrap();
            events
                .unbounded_send(Ok(PtyEvent::Output(b" world".to_vec())))
                .unwrap();
            cx.run_until_parked();
            assert!(grid_text(&session, cx).contains("hello world"));
            session.read_with(cx, |session, _| assert_eq!(session.title.as_ref(), "build"));

            events.unbounded_send(Ok(PtyEvent::Exit(Some(2)))).unwrap();
            drop(events);
            cx.run_until_parked();
            session.update(cx, |session, cx| {
                assert_eq!(session.status, SessionStatus::Exited(Some(2)));
                assert_eq!(session.pty, None);
                session.write(b"ignored", cx);
            });
            cx.run_until_parked();
            assert_eq!(terminals.calls().len(), 1, "no call reaches an exited PTY");
        }

        #[gpui::test]
        fn stop_closes_the_pty_and_waits_for_its_exit(cx: &mut TestAppContext) {
            let terminals = Rc::new(ScriptedTerminals::default());
            let session = session(&terminals, cx);
            let events = terminals.complete_spawn(Handle(4));
            cx.run_until_parked();
            session.update(cx, |session, _| session.stop());
            assert_eq!(terminals.calls()[1..], [Call::Close(Handle(4))]);
            session.read_with(cx, |session, _| {
                assert_eq!(
                    session.status,
                    SessionStatus::Ready,
                    "the exit is still pending"
                );
            });

            events.unbounded_send(Ok(PtyEvent::Exit(None))).unwrap();
            cx.run_until_parked();
            session.read_with(cx, |session, _| {
                assert_eq!(session.status, SessionStatus::Exited(None));
            });
        }

        #[gpui::test]
        fn restart_spawns_a_fresh_process_and_ignores_the_previous_stream(cx: &mut TestAppContext) {
            let terminals = Rc::new(ScriptedTerminals::default());
            let session = session(&terminals, cx);
            let first = terminals.complete_spawn(Handle(1));
            first
                .unbounded_send(Ok(PtyEvent::Output(b"old".to_vec())))
                .unwrap();
            first.unbounded_send(Ok(PtyEvent::Exit(Some(0)))).unwrap();
            cx.run_until_parked();

            session.update(cx, |session, cx| session.restart(cx));
            cx.run_until_parked();
            assert!(
                !grid_text(&session, cx).contains("old"),
                "restart clears the grid"
            );
            let _ = first.unbounded_send(Ok(PtyEvent::Output(b"stale".to_vec())));
            let _second = terminals.complete_spawn(Handle(2));
            cx.run_until_parked();

            assert_eq!(
                terminals.calls(),
                vec![
                    Call::Spawn(PtySpec {
                        columns: 80,
                        rows: 24,
                        ..launch()
                    }),
                    Call::Spawn(PtySpec {
                        columns: 80,
                        rows: 24,
                        ..launch()
                    }),
                ]
            );
            assert!(!grid_text(&session, cx).contains("stale"));
            session.read_with(cx, |session, _| {
                assert_eq!(session.status, SessionStatus::Ready);
                assert_eq!(session.pty, Some(Handle(2)));
            });
        }

        #[gpui::test]
        fn a_failed_spawn_shows_the_host_error(cx: &mut TestAppContext) {
            let terminals = Rc::new(ScriptedTerminals::default());
            let session = session(&terminals, cx);
            terminals.fail_spawn(HostError::Unsupported);
            cx.run_until_parked();
            session.read_with(cx, |session, _| {
                assert_eq!(session.status, SessionStatus::Failed);
                assert_eq!(
                    session.error.as_deref(),
                    Some(HostError::Unsupported.to_string().as_str())
                );
            });
        }

        #[gpui::test]
        fn a_stream_that_ends_without_an_exit_fails_the_session(cx: &mut TestAppContext) {
            let terminals = Rc::new(ScriptedTerminals::default());
            let session = session(&terminals, cx);
            drop(terminals.complete_spawn(Handle(5)));
            cx.run_until_parked();
            session.read_with(cx, |session, _| {
                assert_eq!(session.status, SessionStatus::Failed);
                assert_eq!(session.pty, None);
            });
            assert_eq!(terminals.calls()[1..], [Call::Close(Handle(5))]);
        }

        #[gpui::test]
        fn dropping_the_session_closes_its_pty(cx: &mut TestAppContext) {
            let terminals = Rc::new(ScriptedTerminals::default());
            let session = session(&terminals, cx);
            let _events = terminals.complete_spawn(Handle(6));
            cx.run_until_parked();
            drop(session);
            cx.update(|_| {});
            assert_eq!(terminals.calls()[1..], [Call::Close(Handle(6))]);
        }

        #[gpui::test]
        fn dropping_the_session_while_spawning_cancels_the_spawn(cx: &mut TestAppContext) {
            let terminals = Rc::new(ScriptedTerminals::default());
            let session = session(&terminals, cx);
            drop(session);
            // Releasing the entity drops its process task; the executor then
            // drops the task's future, and with it the spawn future.
            cx.update(|_| {});
            cx.run_until_parked();
            let pending = terminals.spawns.borrow_mut().pop_front().expect("spawn");
            assert!(pending.is_canceled(), "the spawn future was dropped");
        }
    }
}
