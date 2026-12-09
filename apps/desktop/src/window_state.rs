//! Native window geometry persistence equivalent to the original desktop
//! window-state plugin. Writes are coalesced off the render thread and a close
//! flush guarantees the final restore bounds reach disk.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context as _, Result};
use gpui::{point, px, size, App, Bounds, Pixels, WindowBounds};
use serde::{Deserialize, Serialize};

use crate::host::storage::{replace_file_atomically, NewFileMode, WINDOW_STATE_FILE};

const SCHEMA_VERSION: u32 = 1;
const MIN_WIDTH: f32 = 1100.0;
const MIN_HEIGHT: f32 = 720.0;
const IDEAL_MIN_WIDTH: f32 = 1280.0;
const IDEAL_MIN_HEIGHT: f32 = 800.0;
const WIDTH_RATIO: f32 = 0.8;
const HEIGHT_RATIO: f32 = 0.9;
const MIN_VISIBLE_X: f32 = 96.0;
const MIN_VISIBLE_Y: f32 = 48.0;

static WRITER: OnceLock<crossbeam_channel::Sender<WriteCommand>> = OnceLock::new();

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum WindowMode {
    Windowed,
    Maximized,
    Fullscreen,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
struct SavedWindowState {
    schema_version: u32,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    mode: WindowMode,
}

enum WriteCommand {
    Update(SavedWindowState),
    Flush(
        SavedWindowState,
        crossbeam_channel::Sender<Result<(), String>>,
    ),
}

pub fn initial_window_bounds(cx: &App) -> WindowBounds {
    let displays = cx
        .displays()
        .into_iter()
        .map(|display| Rect::from_bounds(display.bounds()))
        .collect::<Vec<_>>();
    let fallback_display = cx
        .primary_display()
        .map(|display| Rect::from_bounds(display.bounds()))
        .or_else(|| displays.first().copied())
        .unwrap_or(Rect {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 900.0,
        });
    let fallback = default_state(fallback_display);
    let state = load_from(&window_state_path())
        .ok()
        .and_then(|state| repair_state(state, &displays))
        .unwrap_or(fallback);
    state.into_window_bounds()
}

/// Default centered bounds for an additional project window. Only the first
/// process window restores the last saved geometry; subsequent windows use
/// the original 80% × 90% session preset instead of stacking exactly over the
/// restored window.
pub fn new_window_bounds(cx: &App) -> WindowBounds {
    let display = cx
        .primary_display()
        .map(|display| Rect::from_bounds(display.bounds()))
        .or_else(|| {
            cx.displays()
                .first()
                .map(|display| Rect::from_bounds(display.bounds()))
        })
        .unwrap_or(Rect {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 900.0,
        });
    default_state(display).into_window_bounds()
}

pub fn queue(bounds: WindowBounds) {
    let state = SavedWindowState::from_window_bounds(bounds);
    if writer().send(WriteCommand::Update(state)).is_err() {
        tracing::warn!("window-state persistence worker stopped");
    }
}

pub fn flush(bounds: WindowBounds) {
    let (sender, receiver) = crossbeam_channel::bounded(1);
    if writer()
        .send(WriteCommand::Flush(
            SavedWindowState::from_window_bounds(bounds),
            sender,
        ))
        .is_err()
    {
        tracing::warn!("window-state persistence worker stopped before close flush");
        return;
    }
    match receiver.recv_timeout(Duration::from_secs(2)) {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(%error, "window-state close flush failed"),
        Err(error) => tracing::warn!(%error, "window-state close flush timed out"),
    }
}

fn writer() -> &'static crossbeam_channel::Sender<WriteCommand> {
    WRITER.get_or_init(|| {
        let (sender, receiver) = crossbeam_channel::unbounded();
        let path = window_state_path();
        std::thread::Builder::new()
            .name("chro-window-state-writer".into())
            .spawn(move || writer_loop(&path, receiver))
            .expect("spawn window-state persistence worker");
        sender
    })
}

fn writer_loop(path: &Path, receiver: crossbeam_channel::Receiver<WriteCommand>) {
    let mut pending = None;
    loop {
        let command = if pending.is_some() {
            match receiver.recv_timeout(Duration::from_millis(250)) {
                Ok(command) => command,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                    if let Some(state) = pending.take() {
                        if let Err(error) = persist_to(path, state) {
                            tracing::warn!(%error, "failed to persist native window state");
                        }
                    }
                    continue;
                }
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            let Ok(command) = receiver.recv() else {
                break;
            };
            command
        };
        match command {
            WriteCommand::Update(state) => pending = Some(state),
            WriteCommand::Flush(state, response) => {
                pending = None;
                let result = persist_to(path, state).map_err(|error| format!("{error:#}"));
                let _ = response.send(result);
            }
        }
    }
    if let Some(state) = pending {
        let _ = persist_to(path, state);
    }
}

fn window_state_path() -> PathBuf {
    settings::app_data_dir().join(WINDOW_STATE_FILE)
}

fn load_from(path: &Path) -> Result<SavedWindowState> {
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let state: SavedWindowState =
        serde_json::from_slice(&bytes).with_context(|| format!("decode {}", path.display()))?;
    anyhow::ensure!(state.schema_version == SCHEMA_VERSION, "unsupported schema");
    anyhow::ensure!(state.is_finite(), "non-finite geometry");
    anyhow::ensure!(state.width > 0.0 && state.height > 0.0, "invalid size");
    Ok(state)
}

fn persist_to(path: &Path, state: SavedWindowState) -> Result<()> {
    let payload = serde_json::to_vec_pretty(&state)?;
    replace_file_atomically(path, &payload, NewFileMode::Default)
        .with_context(|| format!("atomically replace {}", path.display()))
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Rect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl Rect {
    fn from_bounds(bounds: Bounds<Pixels>) -> Self {
        Self {
            x: bounds.origin.x.into(),
            y: bounds.origin.y.into(),
            width: bounds.size.width.into(),
            height: bounds.size.height.into(),
        }
    }

    fn right(self) -> f32 {
        self.x + self.width
    }

    fn bottom(self) -> f32 {
        self.y + self.height
    }

    fn intersection_area(self, other: Self) -> f32 {
        let width = (self.right().min(other.right()) - self.x.max(other.x)).max(0.0);
        let height = (self.bottom().min(other.bottom()) - self.y.max(other.y)).max(0.0);
        width * height
    }
}

fn default_state(display: Rect) -> SavedWindowState {
    let width = (display.width * WIDTH_RATIO)
        .max(IDEAL_MIN_WIDTH)
        .min(display.width)
        .max(1.0);
    let height = (display.height * HEIGHT_RATIO)
        .max(IDEAL_MIN_HEIGHT)
        .min(display.height)
        .max(1.0);
    SavedWindowState {
        schema_version: SCHEMA_VERSION,
        x: display.x + (display.width - width) / 2.0,
        y: display.y + (display.height - height) / 2.0,
        width,
        height,
        mode: WindowMode::Windowed,
    }
}

fn repair_state(mut state: SavedWindowState, displays: &[Rect]) -> Option<SavedWindowState> {
    if !state.is_finite() || state.width <= 0.0 || state.height <= 0.0 {
        return None;
    }
    let saved = Rect {
        x: state.x,
        y: state.y,
        width: state.width,
        height: state.height,
    };
    let display = displays.iter().copied().max_by(|left, right| {
        saved
            .intersection_area(*left)
            .total_cmp(&saved.intersection_area(*right))
    })?;
    if saved.intersection_area(display) <= 0.0 {
        return None;
    }
    state.width = state.width.max(MIN_WIDTH).min(display.width).max(1.0);
    state.height = state.height.max(MIN_HEIGHT).min(display.height).max(1.0);
    state.x = state.x.clamp(
        display.x - state.width + MIN_VISIBLE_X.min(state.width),
        display.right() - MIN_VISIBLE_X.min(state.width),
    );
    state.y = state.y.clamp(
        display.y - state.height + MIN_VISIBLE_Y.min(state.height),
        display.bottom() - MIN_VISIBLE_Y.min(state.height),
    );
    Some(state)
}

impl SavedWindowState {
    fn is_finite(self) -> bool {
        [self.x, self.y, self.width, self.height]
            .into_iter()
            .all(f32::is_finite)
    }

    fn from_window_bounds(bounds: WindowBounds) -> Self {
        let (mode, bounds) = match bounds {
            WindowBounds::Windowed(bounds) => (WindowMode::Windowed, bounds),
            WindowBounds::Maximized(bounds) => (WindowMode::Maximized, bounds),
            WindowBounds::Fullscreen(bounds) => (WindowMode::Fullscreen, bounds),
        };
        Self {
            schema_version: SCHEMA_VERSION,
            x: bounds.origin.x.into(),
            y: bounds.origin.y.into(),
            width: bounds.size.width.into(),
            height: bounds.size.height.into(),
            mode,
        }
    }

    fn into_window_bounds(self) -> WindowBounds {
        let bounds = Bounds::new(
            point(px(self.x), px(self.y)),
            size(px(self.width), px(self.height)),
        );
        match self.mode {
            WindowMode::Windowed => WindowBounds::Windowed(bounds),
            WindowMode::Maximized => WindowBounds::Maximized(bounds),
            WindowMode::Fullscreen => WindowBounds::Fullscreen(bounds),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(x: f32, y: f32, width: f32, height: f32) -> SavedWindowState {
        SavedWindowState {
            schema_version: SCHEMA_VERSION,
            x,
            y,
            width,
            height,
            mode: WindowMode::Maximized,
        }
    }

    #[test]
    fn original_session_preset_is_centered_and_constrained() {
        let saved = default_state(Rect {
            x: 100.0,
            y: 20.0,
            width: 1920.0,
            height: 1080.0,
        });
        assert_eq!(saved.width, 1536.0);
        assert_eq!(saved.height, 972.0);
        assert_eq!((saved.x, saved.y), (292.0, 74.0));
    }

    #[test]
    fn stale_offscreen_geometry_is_rejected() {
        let display = Rect {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 900.0,
        };
        assert_eq!(
            repair_state(state(4000.0, 0.0, 1200.0, 800.0), &[display]),
            None
        );
    }

    #[test]
    fn partially_visible_geometry_is_clamped_without_losing_mode() {
        let display = Rect {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 900.0,
        };
        let repaired = repair_state(state(-1000.0, -700.0, 1200.0, 800.0), &[display]).unwrap();
        assert_eq!(repaired.mode, WindowMode::Maximized);
        assert!(repaired.x >= -repaired.width + MIN_VISIBLE_X);
        assert!(repaired.y >= -repaired.height + MIN_VISIBLE_Y);
    }

    #[test]
    fn persisted_document_round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("window.json");
        let expected = state(20.0, 40.0, 1280.0, 800.0);
        persist_to(&path, expected).unwrap();
        assert_eq!(load_from(&path).unwrap(), expected);
    }
}
