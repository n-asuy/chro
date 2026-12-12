//! X11 window policy and permission-free global input sampling.
//!
//! GPUI owns the edge window; this module talks to the same X server over a
//! connection of its own and only adjusts that window's properties, geometry,
//! stacking, mapping and input shape. Every coordinate GPUI or the edge model
//! sees is in logical pixels; X11 works in device pixels, so values are divided
//! by the window's scale factor on the way out. Global cursor positions follow
//! the AppKit convention the edge model was written against: logical pixels,
//! y growing upward from the bottom of the root window.

use super::*;
use ::shell::edge::model::Rect;
use gpui::Window;
use std::cell::RefCell;
use std::collections::HashMap;
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    self, AtomEnum, ConfigureWindowAux, ConnectionExt as _, KeyButMask, MapState, PropMode,
    StackMode,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// GPUI selects its Linux backend the same way: Wayland whenever a Wayland
/// display is advertised, X11 otherwise. Wayland compositors do not let a
/// client place a window or keep it above other applications, so the edge is
/// only offered on X11 sessions.
pub fn supported() -> bool {
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    !set("WAYLAND_DISPLAY") && set("DISPLAY") && with_x(|_| ()).is_some()
}

struct Atoms {
    net_wm_state: u32,
    net_wm_state_above: u32,
    net_wm_state_sticky: u32,
    net_wm_state_skip_taskbar: u32,
    net_wm_state_skip_pager: u32,
    net_wm_state_hidden: u32,
    net_wm_window_type: u32,
    net_wm_window_type_utility: u32,
    net_wm_user_time: u32,
    net_workarea: u32,
    net_current_desktop: u32,
    motif_wm_hints: u32,
}

struct X {
    conn: RustConnection,
    root: u32,
    root_height: u16,
    atoms: Atoms,
    /// Keycodes bound to modifiers. Modifier presses are flag changes, not
    /// key downs, exactly like AppKit's key-down event counter.
    modifier_keys: [bool; 256],
    escape_keys: Vec<u8>,
    pressed: [u8; 32],
    key_downs: u64,
    /// Whether each edge window currently takes the pointer, and the window
    /// chain (the window and its window-manager frames) that state was
    /// applied to.
    pointer_taken: HashMap<u32, (bool, Vec<u32>)>,
    engaged: HashMap<u32, bool>,
}

/// Device pixels per logical pixel of the edge window, last seen by
/// [`dock`]. Global samples carry no window of their own and are taken on
/// the input thread, over a connection of its own.
static SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3f80_0000);

fn scale() -> f32 {
    f32::from_bits(SCALE.load(std::sync::atomic::Ordering::Relaxed))
}

thread_local! {
    static CONNECTION: RefCell<Option<Option<X>>> = const { RefCell::new(None) };
}

fn with_x<R>(f: impl FnOnce(&mut X) -> R) -> Option<R> {
    CONNECTION.with(|slot| {
        let mut slot = slot.borrow_mut();
        let x = slot.get_or_insert_with(|| match X::connect() {
            Ok(x) => Some(x),
            Err(error) => {
                tracing::warn!(%error, "edge: X11 connection unavailable");
                None
            }
        });
        x.as_mut().map(f)
    })
}

impl X {
    fn connect() -> anyhow::Result<Self> {
        let (conn, screen) = RustConnection::connect(None)?;
        let setup_screen = &conn.setup().roots[screen];
        let root = setup_screen.root;
        let root_height = setup_screen.height_in_pixels;
        let intern = |name: &str| -> anyhow::Result<u32> {
            Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
        };
        let atoms = Atoms {
            net_wm_state: intern("_NET_WM_STATE")?,
            net_wm_state_above: intern("_NET_WM_STATE_ABOVE")?,
            net_wm_state_sticky: intern("_NET_WM_STATE_STICKY")?,
            net_wm_state_skip_taskbar: intern("_NET_WM_STATE_SKIP_TASKBAR")?,
            net_wm_state_skip_pager: intern("_NET_WM_STATE_SKIP_PAGER")?,
            net_wm_state_hidden: intern("_NET_WM_STATE_HIDDEN")?,
            net_wm_window_type: intern("_NET_WM_WINDOW_TYPE")?,
            net_wm_window_type_utility: intern("_NET_WM_WINDOW_TYPE_UTILITY")?,
            net_wm_user_time: intern("_NET_WM_USER_TIME")?,
            net_workarea: intern("_NET_WORKAREA")?,
            net_current_desktop: intern("_NET_CURRENT_DESKTOP")?,
            motif_wm_hints: intern("_MOTIF_WM_HINTS")?,
        };
        let mapping = conn.get_modifier_mapping()?.reply()?;
        let mut modifier_keys = [false; 256];
        for &code in &mapping.keycodes {
            if code != 0 {
                modifier_keys[code as usize] = true;
            }
        }
        let escape_keys = keycodes_for(&conn, ESCAPE_KEYSYM)?;
        let pressed = conn.query_keymap()?.reply()?.keys;
        Ok(Self {
            conn,
            root,
            root_height,
            atoms,
            modifier_keys,
            escape_keys,
            pressed,
            key_downs: 0,
            pointer_taken: HashMap::new(),
            engaged: HashMap::new(),
        })
    }

    fn states(&self) -> [u32; 4] {
        [
            self.atoms.net_wm_state_above,
            self.atoms.net_wm_state_sticky,
            self.atoms.net_wm_state_skip_taskbar,
            self.atoms.net_wm_state_skip_pager,
        ]
    }

    /// Initial-state properties a window manager reads when the window maps.
    fn prepare_map(&self, window: u32) -> Option<()> {
        self.conn
            .change_property32(
                PropMode::REPLACE,
                window,
                self.atoms.net_wm_state,
                AtomEnum::ATOM,
                &self.states(),
            )
            .ok()?;
        Some(())
    }

    /// The window and every ancestor below the root. A reparenting window
    /// manager wraps the window in a frame of the same size, and the frame
    /// receives clicks wherever the window itself does not.
    fn chain(&self, window: u32) -> Vec<u32> {
        let mut chain = vec![window];
        let mut current = window;
        while let Some(tree) = self
            .conn
            .query_tree(current)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
        {
            if tree.parent == self.root || tree.parent == x11rb::NONE {
                break;
            }
            chain.push(tree.parent);
            current = tree.parent;
        }
        chain
    }

    /// Sampled every tick, so an unchanged state costs no round trip.
    fn set_pointer_taken(&mut self, window: u32, take: bool) -> Option<()> {
        if self
            .pointer_taken
            .get(&window)
            .is_some_and(|(taken, _)| *taken == take)
        {
            return Some(());
        }
        let chain = self.chain(window);
        self.apply_pointer(window, take, chain)
    }

    fn apply_pointer(&mut self, window: u32, take: bool, chain: Vec<u32>) -> Option<()> {
        for &target in &chain {
            if take {
                self.conn
                    .shape_mask(shape::SO::SET, shape::SK::INPUT, target, 0, 0, x11rb::NONE)
                    .ok()?;
            } else {
                // An empty input region lets clicks fall through to the
                // application underneath, like an AppKit window that ignores
                // mouse events.
                self.conn
                    .shape_rectangles(
                        shape::SO::SET,
                        shape::SK::INPUT,
                        xproto::ClipOrdering::UNSORTED,
                        target,
                        0,
                        0,
                        &[],
                    )
                    .ok()?;
            }
        }
        self.conn.flush().ok()?;
        self.pointer_taken.insert(window, (take, chain));
        Some(())
    }

    /// Reapplies the pointer state when the window manager has framed the
    /// window again since it was last applied.
    fn refresh_pointer(&mut self, window: u32) {
        let Some((take, applied)) = self.pointer_taken.get(&window).cloned() else {
            return;
        };
        let chain = self.chain(window);
        if chain != applied {
            let _ = self.apply_pointer(window, take, chain);
        }
    }

    fn viewable(&self, window: u32) -> bool {
        self.conn
            .get_window_attributes(window)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|attributes| attributes.map_state == MapState::VIEWABLE)
    }

    fn minimized(&self, window: u32) -> bool {
        self.conn
            .get_property(
                false,
                window,
                self.atoms.net_wm_state,
                AtomEnum::ATOM,
                0,
                64,
            )
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| {
                reply
                    .value32()
                    .map(|mut atoms| atoms.any(|atom| atom == self.atoms.net_wm_state_hidden))
            })
            .unwrap_or(false)
    }

    /// Window origin and size in device pixels, relative to the root.
    fn frame(&self, window: u32) -> Option<Rect> {
        let geometry = self.conn.get_geometry(window).ok()?.reply().ok()?;
        let origin = self
            .conn
            .translate_coordinates(window, self.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        Some(Rect {
            x: origin.dst_x as f32,
            y: origin.dst_y as f32,
            width: geometry.width as f32,
            height: geometry.height as f32,
        })
    }

    /// Monitor rectangles in device pixels. RandR 1.5 reports logical
    /// monitors; without it the whole root is one monitor.
    fn monitors(&self) -> Vec<Rect> {
        let monitors = self
            .conn
            .randr_get_monitors(self.root, true)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|reply| {
                reply
                    .monitors
                    .iter()
                    .map(|monitor| Rect {
                        x: monitor.x as f32,
                        y: monitor.y as f32,
                        width: monitor.width as f32,
                        height: monitor.height as f32,
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if monitors.is_empty() {
            let screen = &self.conn.setup().roots[0];
            vec![Rect {
                x: 0.0,
                y: 0.0,
                width: screen.width_in_pixels as f32,
                height: screen.height_in_pixels as f32,
            }]
        } else {
            monitors
        }
    }

    /// The current desktop's work area (the root minus panels), if the window
    /// manager publishes one.
    fn work_area(&self) -> Option<Rect> {
        let desktop = self
            .conn
            .get_property(
                false,
                self.root,
                self.atoms.net_current_desktop,
                AtomEnum::CARDINAL,
                0,
                1,
            )
            .ok()?
            .reply()
            .ok()?
            .value32()?
            .next()
            .unwrap_or(0);
        let areas = self
            .conn
            .get_property(
                false,
                self.root,
                self.atoms.net_workarea,
                AtomEnum::CARDINAL,
                0,
                u32::MAX / 4,
            )
            .ok()?
            .reply()
            .ok()?
            .value32()?
            .collect::<Vec<_>>();
        let [x, y, width, height] = *areas.as_chunks::<4>().0.get(desktop as usize)?;
        Some(Rect {
            x: x as f32,
            y: y as f32,
            width: width as f32,
            height: height as f32,
        })
    }

    fn pointer(&self) -> Option<xproto::QueryPointerReply> {
        self.conn.query_pointer(self.root).ok()?.reply().ok()
    }

    /// Counts keys that went down since the previous sample, excluding
    /// modifiers. The keymap is polled, so presses shorter than one poll
    /// interval are missed, but a press held across a sample never is.
    fn advance_keys(&mut self) -> Option<(u64, bool)> {
        let keys = self.conn.query_keymap().ok()?.reply().ok()?.keys;
        self.key_downs += key_downs_between(&self.pressed, &keys, &self.modifier_keys);
        self.pressed = keys;
        let escape = self.escape_keys.iter().any(|&code| pressed(&keys, code));
        Some((self.key_downs, escape))
    }
}

const ESCAPE_KEYSYM: u32 = 0xff1b;

fn pressed(keymap: &[u8; 32], code: u8) -> bool {
    keymap[code as usize / 8] & (1 << (code % 8)) != 0
}

/// Non-modifier keys up in `before` and down in `now`.
fn key_downs_between(before: &[u8; 32], now: &[u8; 32], modifiers: &[bool; 256]) -> u64 {
    (0..=u8::MAX)
        .filter(|&code| pressed(now, code) && !pressed(before, code) && !modifiers[code as usize])
        .count() as u64
}

fn keycodes_for(conn: &RustConnection, keysym: u32) -> anyhow::Result<Vec<u8>> {
    let setup = conn.setup();
    let (min, max) = (setup.min_keycode, setup.max_keycode);
    let mapping = conn.get_keyboard_mapping(min, max - min + 1)?.reply()?;
    let per = mapping.keysyms_per_keycode.max(1) as usize;
    Ok(mapping
        .keysyms
        .chunks(per)
        .enumerate()
        .filter(|(_, syms)| syms.contains(&keysym))
        .map(|(index, _)| min + index as u8)
        .collect())
}

fn x_window(window: &Window) -> Option<u32> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).ok(),
        _ => None,
    }
}

fn containing(monitors: &[Rect], x: f32, y: f32) -> Option<Rect> {
    monitors
        .iter()
        .copied()
        .find(|monitor| monitor.contains(x, y))
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.width).min(b.x + b.width);
    let bottom = (a.y + a.height).min(b.y + b.height);
    (right > x && bottom > y).then_some(Rect {
        x,
        y,
        width: right - x,
        height: bottom - y,
    })
}

pub fn configure(window: &Window, capture: bool) {
    let Some(id) = x_window(window) else {
        return;
    };
    with_x(|x| -> Option<()> {
        x.conn
            .change_property32(
                PropMode::REPLACE,
                id,
                x.atoms.net_wm_window_type,
                AtomEnum::ATOM,
                &[x.atoms.net_wm_window_type_utility],
            )
            .ok()?;
        // Motif hints: the edge draws all of its own chrome.
        x.conn
            .change_property32(
                PropMode::REPLACE,
                id,
                x.atoms.motif_wm_hints,
                x.atoms.motif_wm_hints,
                &[2, 0, 0, 0, 0],
            )
            .ok()?;
        // A zero user time asks the window manager not to focus the window
        // when it maps, like AppKit's non-activating panel.
        x.conn
            .change_property32(
                PropMode::REPLACE,
                id,
                x.atoms.net_wm_user_time,
                AtomEnum::CARDINAL,
                &[0],
            )
            .ok()?;
        x.prepare_map(id)?;
        x.set_pointer_taken(id, capture)
    });
}

pub fn set_layer(window: &Window, layer: Layer) {
    let Some(id) = x_window(window) else {
        return;
    };
    with_x(|x| -> Option<()> {
        let engaged = layer == Layer::Engaged;
        if x.engaged.insert(id, engaged) == Some(engaged) {
            return Some(());
        }
        // The edge always stays above ordinary windows. Engaging it also
        // raises it above other always-on-top windows (panels, other
        // utilities), the X11 counterpart of the status window level.
        if engaged && x.viewable(id) {
            x.conn
                .configure_window(id, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))
                .ok()?;
            x.conn.flush().ok()?;
        }
        Some(())
    });
}

pub fn dock(window: &Window, side: Side, capture: bool, panel_open: bool) -> Option<(f32, f32)> {
    let id = x_window(window)?;
    let scale = window.scale_factor();
    with_x(|x| -> Option<(f32, f32)> {
        SCALE.store(scale.to_bits(), std::sync::atomic::Ordering::Relaxed);
        x.refresh_pointer(id);
        let monitors = x.monitors();
        let screen = if capture {
            let pointer = x.pointer()?;
            containing(&monitors, pointer.root_x as f32, pointer.root_y as f32)
        } else {
            x.frame(id).and_then(|frame| {
                containing(
                    &monitors,
                    frame.x + frame.width / 2.0,
                    frame.y + frame.height / 2.0,
                )
            })
        }
        .or_else(|| monitors.first().copied())?;
        let area = if capture {
            screen
        } else {
            x.work_area()
                .and_then(|work| intersect(screen, work))
                .unwrap_or(screen)
        };
        let area_width = area.width / scale;
        let area_height = area.height / scale;
        let width = if capture {
            area_width
        } else {
            ::shell::edge::style::edge_frame_width(
                area_width,
                panel_open,
                ::shell::edge::style::SESSION_CARD_WIDTH,
                ::shell::edge::style::SIDE_PANEL_WIDTH,
            )
        };
        let device_width = (width * scale).round();
        let next = Rect {
            x: if side == Side::Right {
                area.x + area.width - device_width
            } else {
                area.x
            },
            y: area.y,
            width: device_width,
            height: area.height,
        };
        // In the samples' space: logical pixels, y up from the root's bottom.
        set_region(Region {
            x: next.x / scale,
            y: (f32::from(x.root_height) - next.y - next.height) / scale,
            width: next.width / scale,
            height: next.height / scale,
        });
        if x.frame(id) != Some(next) {
            x.conn
                .configure_window(
                    id,
                    &ConfigureWindowAux::new()
                        .x(next.x as i32)
                        .y(next.y as i32)
                        .width(next.width as u32)
                        .height(next.height as u32),
                )
                .ok()?;
            x.conn.flush().ok()?;
        }
        Some((width, area_height))
    })
    .flatten()
}

pub fn show(window: &Window, visible: bool) {
    let Some(id) = x_window(window) else {
        return;
    };
    with_x(|x| -> Option<()> {
        let mapped = x.viewable(id);
        if visible && !mapped {
            // A withdrawn window loses its state; restate it before mapping.
            x.prepare_map(id)?;
            x.conn.map_window(id).ok()?;
            x.conn.flush().ok()?;
            // Mapping gives the window a new frame.
            x.refresh_pointer(id);
        } else if !visible && mapped {
            x.conn.unmap_window(id).ok()?;
            x.set_pointer_taken(id, false)?;
        }
        x.conn.flush().ok()?;
        Some(())
    });
}

/// Hides an ordinary main window while the edge stands in for it. Returns
/// false when it was not on screen (already hidden or minimized).
pub fn hide_window(window: &Window) -> bool {
    let Some(id) = x_window(window) else {
        return false;
    };
    with_x(|x| {
        if !x.viewable(id) || x.minimized(id) {
            return false;
        }
        x.conn.unmap_window(id).is_ok() && x.conn.flush().is_ok()
    })
    .unwrap_or(false)
}

/// Maps a main window hidden by [`hide_window`] so it can be activated.
pub fn reveal_window(window: &Window) {
    let Some(id) = x_window(window) else {
        return;
    };
    with_x(|x| {
        if !x.viewable(id) {
            let _ = x.conn.map_window(id);
            let _ = x.conn.flush();
        }
    });
}

pub fn drop_side(window: &Window) -> Side {
    let _ = window;
    with_x(|x| {
        let pointer = x.pointer()?;
        let (px, py) = (pointer.root_x as f32, pointer.root_y as f32);
        let monitor = containing(&x.monitors(), px, py)?;
        Some(if px < monitor.x + monitor.width / 2.0 {
            Side::Left
        } else {
            Side::Right
        })
    })
    .flatten()
    .unwrap_or_default()
}

pub fn take_pointer(window: &Window, take: bool) {
    if let Some(id) = x_window(window) {
        with_x(|x| x.set_pointer_taken(id, take));
    }
}

/// X11 input methods follow keyboard focus, which the edge window already
/// takes; there is no app activation to hand over.
pub fn text_entry(_: &Window, _: bool, _: bool) {}

pub fn local_cursor(window: &Window, global: (f32, f32)) -> Option<(f32, f32)> {
    let _ = global;
    let id = x_window(window)?;
    let scale = window.scale_factor();
    with_x(|x| {
        let pointer = x.conn.query_pointer(id).ok()?.reply().ok()?;
        Some((pointer.win_x as f32 / scale, pointer.win_y as f32 / scale))
    })
    .flatten()
}

pub fn sample() -> Option<Sample> {
    with_x(|x| {
        let pointer = x.pointer()?;
        let (key_downs, _escape) = x.advance_keys()?;
        let mask = pointer.mask;
        Some(Sample {
            cursor: (
                pointer.root_x as f32 / scale(),
                (x.root_height as f32 - pointer.root_y as f32) / scale(),
            ),
            keys: KeyState {
                option: mask.contains(KeyButMask::MOD1),
                other_modifier: mask.contains(KeyButMask::SHIFT)
                    || mask.contains(KeyButMask::CONTROL)
                    || mask.contains(KeyButMask::MOD4),
                key_downs,
            },
            button: mask.contains(KeyButMask::BUTTON1),
            // The pointer query carries modifiers only; nothing on Linux
            // reads Escape from the sample (the region picker is macOS's).
            escape: false,
        })
    })
    .flatten()
}

pub fn play_sound(name: &str) {
    let bytes: &'static [u8] = match name {
        "complete" => include_bytes!("../../../assets/edge-sounds/complete.wav"),
        "question" => include_bytes!("../../../assets/edge-sounds/question.wav"),
        "start" => include_bytes!("../../../assets/edge-sounds/record-start.wav"),
        "stop" => include_bytes!("../../../assets/edge-sounds/record-stop.wav"),
        _ => include_bytes!("../../../assets/edge-sounds/confirm.wav"),
    };
    sound::play(bytes);
}

/// One output stream for the process, opened on first use on its own thread
/// so a slow or missing audio device never blocks the UI.
mod sound {
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Mutex, OnceLock};

    static PLAYER: OnceLock<Mutex<Sender<&'static [u8]>>> = OnceLock::new();

    pub fn play(bytes: &'static [u8]) {
        let player = PLAYER.get_or_init(|| {
            let (sender, receiver) = channel::<&'static [u8]>();
            let spawned = std::thread::Builder::new()
                .name("chro-edge-sound".into())
                .spawn(move || {
                    let stream = match rodio::OutputStreamBuilder::open_default_stream() {
                        Ok(stream) => stream,
                        Err(error) => {
                            tracing::warn!(%error, "edge: no audio output");
                            return;
                        }
                    };
                    let mut current: Option<rodio::Sink> = None;
                    for bytes in receiver {
                        match rodio::Decoder::new(std::io::Cursor::new(bytes)) {
                            Ok(source) => {
                                // A new chime replaces the previous one, as
                                // NSSound's stop-then-play does.
                                if let Some(sink) = current.take() {
                                    sink.stop();
                                }
                                let sink = rodio::Sink::connect_new(stream.mixer());
                                sink.append(source);
                                current = Some(sink);
                            }
                            Err(error) => tracing::warn!(%error, "edge: undecodable sound"),
                        }
                    }
                });
            if let Err(error) = spawned {
                tracing::warn!(%error, "edge: sound thread failed to start");
            }
            Mutex::new(sender)
        });
        if let Ok(sender) = player.lock() {
            let _ = sender.send(bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keymap(codes: &[u8]) -> [u8; 32] {
        let mut map = [0; 32];
        for &code in codes {
            map[code as usize / 8] |= 1 << (code % 8);
        }
        map
    }

    #[test]
    fn only_newly_pressed_non_modifier_keys_count_as_key_downs() {
        let mut modifiers = [false; 256];
        modifiers[64] = true; // Alt
        let before = keymap(&[38]);
        let now = keymap(&[38, 39, 64, 255]);
        // 38 was already down, 64 is a modifier: 39 and 255 went down.
        assert_eq!(key_downs_between(&before, &now, &modifiers), 2);
        assert_eq!(key_downs_between(&now, &now, &modifiers), 0);
        assert_eq!(key_downs_between(&now, &before, &modifiers), 0);
    }

    #[test]
    fn the_work_area_clips_a_monitor_and_disjoint_rects_do_not_intersect() {
        let monitor = Rect {
            x: 1920.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        };
        let work = Rect {
            x: 0.0,
            y: 27.0,
            width: 3840.0,
            height: 1053.0,
        };
        assert_eq!(
            intersect(monitor, work),
            Some(Rect {
                x: 1920.0,
                y: 27.0,
                width: 1920.0,
                height: 1053.0,
            })
        );
        let left = Rect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        };
        assert_eq!(intersect(monitor, left), None);
        assert_eq!(containing(&[left, monitor], 2000.0, 10.0), Some(monitor));
        assert_eq!(containing(&[left, monitor], 4000.0, 10.0), None);
    }
}
