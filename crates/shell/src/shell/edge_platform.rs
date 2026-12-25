//! What the edge toolbar needs from the window system it floats in: the
//! window's stacking and docking, its pointer policy, permission-free
//! samples of global input, sounds, and the screen-region picker. A host
//! that opens an edge window gives every window its edge platform; main
//! windows use it to reach the edge window.

use gpui::{App, WeakEntity, Window, WindowHandle};

use crate::edge::model::{Layer, Sample, Side, Target};
use crate::edge::option_tap::OptionGesture;

use super::ChroShell;

pub trait EdgePlatform {
    fn open_focus_bar(
        &self,
        shell: gpui::Entity<ChroShell>,
        window: &Window,
        cx: &mut App,
    ) -> anyhow::Result<()>;
    fn restore_main(&self, window: &Window);
    fn capture_attachment(
        &self,
        shell: WeakEntity<ChroShell>,
        full: bool,
        help: &'static str,
        window: &Window,
        cx: &mut App,
    ) -> anyhow::Result<()>;
    /// The edge window, while it is open.
    fn window(&self) -> Option<WindowHandle<ChroShell>>;
    /// Shows or hides the edge window without closing it.
    fn show(&self, window: &Window, visible: bool);
    /// Docks the window against `side` of the screen under it, wide enough
    /// for the side panel when `panel_open`; the toolbar's origin in the
    /// window, when the window moved.
    fn dock(
        &self,
        window: &Window,
        side: Side,
        capture: bool,
        panel_open: bool,
    ) -> Option<(f32, f32)>;
    fn set_layer(&self, window: &Window, layer: Layer);
    /// Whether the window receives the pointer or lets it through to the
    /// windows below.
    fn take_pointer(&self, window: &Window, take: bool);
    /// Reports, on every edge step, whether a text input has focus in the
    /// key edge window (`typing`) and whether the edge is expanded or shows
    /// a panel (`open`). The system input method composes only for the
    /// active app, and the edge window does not activate the app by itself.
    fn text_entry(&self, window: &Window, typing: bool, open: bool);
    /// The screen side nearest the window, where a dragged toolbar lands.
    fn drop_side(&self, window: &Window) -> Side;
    /// `global` in the window's coordinates.
    fn local_cursor(&self, window: &Window, global: (f32, f32)) -> Option<(f32, f32)>;
    /// Global input from now on: each sample that differs from the last one
    /// in something the edge reads (see [`crate::edge::input`]), until the
    /// stream is dropped. `None` when the platform samples no global input.
    fn input(&self) -> Option<futures::stream::BoxStream<'static, Sample>>;
    fn play_sound(&self, name: &str);
    /// Whether one of the app's main windows has focus.
    fn main_in_front(&self) -> bool;
    /// Opens the region picker over the screen under the pointer; the picked
    /// region and question go to `shell` as a capture of `target`.
    fn open_capture(
        &self,
        shell: WeakEntity<ChroShell>,
        target: Target,
        help: &'static str,
        window: &Window,
        cx: &mut App,
    ) -> anyhow::Result<()>;
    /// Whether the region picker is dictating.
    fn capture_listening(&self, cx: &App) -> bool;
    /// Hands an Option-key gesture to the open region picker.
    fn capture_gesture(&self, gesture: OptionGesture, cx: &mut App);
    /// The geometry probe's configuration, when this run measures the edge.
    #[cfg(feature = "edge-parity")]
    fn parity_config(&self) -> Option<crate::edge::probe::Config>;
    /// Writes a geometry report of the measured run.
    #[cfg(feature = "edge-parity")]
    fn write_parity_geometry(&self, report: &serde_json::Value);
}
