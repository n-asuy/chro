//! What the privacy guide shows and when, in screen points (origin at the
//! primary display's top-left, y down, as the window server reports window
//! bounds). Pure: the platform module feeds it what is on screen.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use speech_to_text::privacy::{Access, Privacy};

/// A list in System Settings > Privacy & Security that accepts an app dropped
/// onto it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrivacyPane {
    ScreenRecording,
}

impl PrivacyPane {
    pub fn privacy(self) -> Privacy {
        match self {
            Self::ScreenRecording => Privacy::ScreenRecording,
        }
    }

    pub fn url(self) -> &'static str {
        speech_to_text::privacy::settings_url(self.privacy())
    }

    pub fn granted(self, access: Access) -> bool {
        access == Access::Granted
    }
}

/// A rectangle in screen points (origin top-left, y down).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn center(self) -> (f64, f64) {
        (
            self.x + (self.width / 2.0 + 0.5).floor(),
            self.y + (self.height / 2.0 + 0.5).floor(),
        )
    }

    pub fn with_origin(self, x: f64, y: f64) -> Self {
        Self { x, y, ..self }
    }

    fn distance_squared(self, point: (f64, f64)) -> f64 {
        let dx = (self.x - point.0)
            .max(0.0)
            .max(point.0 - (self.x + self.width));
        let dy = (self.y - point.1)
            .max(0.0)
            .max(point.1 - (self.y + self.height));
        dx * dx + dy * dy
    }

    fn intersection_area(self, other: Rect) -> f64 {
        let w = (self.x + self.width).min(other.x + other.width) - self.x.max(other.x);
        let h = (self.y + self.height).min(other.y + other.height) - self.y.max(other.y);
        if w > 0.0 && h > 0.0 {
            w * h
        } else {
            0.0
        }
    }
}

/// A display: its full bounds and work area (excluding menu bar and Dock).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Display {
    pub bounds: Rect,
    pub work_area: Rect,
}

fn display_nearest_point(displays: &[Display], point: (f64, f64)) -> Option<Display> {
    displays.iter().copied().min_by(|a, b| {
        a.bounds
            .distance_squared(point)
            .total_cmp(&b.bounds.distance_squared(point))
    })
}

fn display_matching(displays: &[Display], rect: Rect) -> Option<Display> {
    let best = displays.iter().copied().max_by(|a, b| {
        a.bounds
            .intersection_area(rect)
            .total_cmp(&b.bounds.intersection_area(rect))
    })?;
    if best.bounds.intersection_area(rect) > 0.0 {
        Some(best)
    } else {
        display_nearest_point(displays, rect.center())
    }
}

fn clamp_to_area(bounds: Rect, area: Rect) -> Rect {
    Rect {
        x: area.x.max(bounds.x.min(area.x + area.width - bounds.width)),
        y: area
            .y
            .max(bounds.y.min(area.y + area.height - bounds.height)),
        ..bounds
    }
}

/// An on-screen window as the window server lists it, front to back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenWindow {
    pub pid: i32,
    /// 0 for ordinary windows; panels, menus and the Dock sit higher.
    pub layer: i32,
    pub bounds: Rect,
    pub alpha: f64,
}

/// Windows smaller than this are helpers (status items, invisible trackers).
const MIN_WINDOW_SIDE: f64 = 100.0;

/// System Settings' main window while System Settings is in front (owns the
/// frontmost ordinary window). Returns `None` when another app is in front so
/// the guide never floats over unrelated work. Picks the largest window so a
/// password or Touch ID dialog does not pull the guide away.
pub fn frontmost_settings_window(windows: &[ScreenWindow], settings_pids: &[i32]) -> Option<Rect> {
    let mut ordinary = windows.iter().filter(|w| {
        w.layer == 0
            && w.alpha > 0.0
            && w.bounds.width >= MIN_WINDOW_SIDE
            && w.bounds.height >= MIN_WINDOW_SIDE
    });
    let front = ordinary.next()?;
    if !settings_pids.contains(&front.pid) {
        return None;
    }
    let others = ordinary.filter(|w| settings_pids.contains(&w.pid));
    let main = others.fold(front, |main, w| {
        if w.bounds.width * w.bounds.height > main.bounds.width * main.bounds.height {
            w
        } else {
            main
        }
    });
    Some(main.bounds)
}

/// The guide window: the card and the transparent margin its shadow draws in.
pub const GUIDE_WIDTH: f64 = 472.0;
pub const GUIDE_HEIGHT: f64 = 92.0;
pub const GUIDE_MARGIN: f64 = 16.0;
/// Space between the System Settings window and the card.
const GAP: f64 = 8.0;

/// Where the guide opens: under the System Settings window, right-aligned with
/// it (the privacy list sits in its right-hand pane), leaving list buttons
/// uncovered. Without room below on that display it sits over the window's
/// bottom edge instead.
pub fn guide_frame(settings: Rect, displays: &[Display]) -> Rect {
    let x = settings.x + settings.width - GUIDE_WIDTH + GUIDE_MARGIN;
    let below = settings.y + settings.height + GAP - GUIDE_MARGIN;
    let frame = Rect::new(x, below, GUIDE_WIDTH, GUIDE_HEIGHT);
    let Some(display) = display_matching(displays, settings) else {
        return frame;
    };
    let area = display.work_area;
    let frame = if below + GUIDE_HEIGHT > area.y + area.height {
        frame.with_origin(
            x,
            settings.y + settings.height - GUIDE_HEIGHT - GAP + GUIDE_MARGIN,
        )
    } else {
        frame
    };
    clamp_to_area(frame, area)
}

/// One look at the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Observation {
    pub settings_running: bool,
    pub settings_window: Option<Rect>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Show(Rect),
    Hide,
    /// System Settings quit or stayed out of view too long.
    End,
}

/// How long System Settings may take to come up before the guide gives up.
pub const LAUNCH_TIMEOUT_MS: u64 = 60_000;

const BACKGROUND_TIMEOUT_MS: u64 = 20_000;
const PROMPT_TIMEOUT_MS: u64 = 5_000;

/// After a system prompt, wait briefly for the user to open Settings.
/// Once visible, both modes follow the same foreground and quit rules.
#[derive(Clone, Copy, Debug, Default)]
pub struct Watch {
    seen: bool,
    awaiting_prompt_choice: bool,
    waited_ms: u64,
    hidden_ms: u64,
}

impl Watch {
    pub fn after_prompt() -> Self {
        Self {
            awaiting_prompt_choice: true,
            ..Self::default()
        }
    }

    pub fn step(&mut self, observation: Observation, elapsed_ms: u64) -> Step {
        self.waited_ms += elapsed_ms;
        if self.awaiting_prompt_choice && self.waited_ms >= PROMPT_TIMEOUT_MS {
            return Step::End;
        }
        if !observation.settings_running {
            return if self.seen || self.waited_ms >= LAUNCH_TIMEOUT_MS {
                Step::End
            } else {
                Step::Hide
            };
        }
        self.seen = true;
        if let Some(window) = observation.settings_window {
            self.awaiting_prompt_choice = false;
            self.hidden_ms = 0;
            return Step::Show(window);
        }
        self.hidden_ms += elapsed_ms;
        if self.hidden_ms >= BACKGROUND_TIMEOUT_MS {
            Step::End
        } else {
            Step::Hide
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETTINGS: i32 = 42;

    fn window(pid: i32, layer: i32, bounds: Rect) -> ScreenWindow {
        ScreenWindow {
            pid,
            layer,
            bounds,
            alpha: 1.0,
        }
    }

    fn display(width: f64, height: f64) -> Display {
        Display {
            bounds: Rect::new(0.0, 0.0, width, height),
            work_area: Rect::new(0.0, 25.0, width, height - 25.0),
        }
    }

    #[test]
    fn the_settings_window_counts_only_when_it_is_in_front() {
        let settings = Rect::new(100.0, 100.0, 700.0, 600.0);
        let editor = Rect::new(0.0, 0.0, 1200.0, 800.0);
        assert_eq!(
            frontmost_settings_window(
                &[window(SETTINGS, 0, settings), window(7, 0, editor)],
                &[SETTINGS]
            ),
            Some(settings)
        );
        assert_eq!(
            frontmost_settings_window(
                &[window(7, 0, editor), window(SETTINGS, 0, settings)],
                &[SETTINGS]
            ),
            None
        );
    }

    #[test]
    fn panels_helpers_and_invisible_windows_do_not_hide_the_settings_window() {
        let settings = Rect::new(100.0, 100.0, 700.0, 600.0);
        let windows = [
            window(9, 3, Rect::new(0.0, 0.0, 400.0, 90.0)),
            window(9, 0, Rect::new(0.0, 0.0, 24.0, 24.0)),
            ScreenWindow {
                alpha: 0.0,
                ..window(9, 0, Rect::new(0.0, 0.0, 800.0, 800.0))
            },
            window(SETTINGS, 0, settings),
        ];
        assert_eq!(
            frontmost_settings_window(&windows, &[SETTINGS]),
            Some(settings)
        );
    }

    #[test]
    fn a_sheet_or_dialog_in_front_keeps_the_guide_on_the_main_window() {
        let main = Rect::new(100.0, 100.0, 715.0, 620.0);
        let password = Rect::new(330.0, 230.0, 260.0, 370.0);
        assert_eq!(
            frontmost_settings_window(
                &[window(SETTINGS, 0, password), window(SETTINGS, 0, main)],
                &[SETTINGS]
            ),
            Some(main)
        );
    }

    #[test]
    fn the_card_inside_the_shadow_margin_is_440_by_60() {
        let frame = guide_frame(
            Rect::new(200.0, 100.0, 715.0, 600.0),
            &[display(1728.0, 1117.0)],
        );
        assert_eq!(
            (
                frame.width - 2.0 * GUIDE_MARGIN,
                frame.height - 2.0 * GUIDE_MARGIN
            ),
            (440.0, 60.0)
        );
    }

    #[test]
    fn the_guide_opens_under_the_window_right_aligned() {
        let settings = Rect::new(200.0, 100.0, 715.0, 600.0);
        let frame = guide_frame(settings, &[display(1728.0, 1117.0)]);
        assert_eq!(
            frame.x + frame.width - GUIDE_MARGIN,
            settings.x + settings.width
        );
        assert_eq!(frame.y + GUIDE_MARGIN, settings.y + settings.height + GAP);
    }

    #[test]
    fn without_room_below_the_guide_covers_the_window_bottom() {
        let settings = Rect::new(200.0, 400.0, 715.0, 690.0);
        let frame = guide_frame(settings, &[display(1728.0, 1117.0)]);
        assert_eq!(
            frame.y + frame.height - GUIDE_MARGIN,
            settings.y + settings.height - GAP
        );
    }

    #[test]
    fn the_guide_stays_on_the_display() {
        let settings = Rect::new(-300.0, 100.0, 500.0, 600.0);
        let frame = guide_frame(settings, &[display(1728.0, 1117.0)]);
        assert_eq!(frame.x, 0.0);
    }

    fn seen(window: Option<Rect>) -> Observation {
        Observation {
            settings_running: true,
            settings_window: window,
        }
    }

    const GONE: Observation = Observation {
        settings_running: false,
        settings_window: None,
    };

    #[test]
    fn the_guide_follows_system_settings_in_and_out_of_front() {
        let mut watch = Watch::default();
        let settings = Rect::new(0.0, 0.0, 700.0, 600.0);
        assert_eq!(watch.step(GONE, 100), Step::Hide);
        assert_eq!(watch.step(seen(Some(settings)), 100), Step::Show(settings));
        assert_eq!(watch.step(seen(None), 100), Step::Hide);
        assert_eq!(watch.step(GONE, 100), Step::End);
    }

    #[test]
    fn the_guide_gives_up_when_system_settings_never_opens() {
        let mut watch = Watch::default();
        assert_eq!(watch.step(GONE, LAUNCH_TIMEOUT_MS - 1), Step::Hide);
        assert_eq!(watch.step(GONE, 1), Step::End);
    }

    #[test]
    fn only_continuous_time_in_the_background_counts() {
        let mut watch = Watch::default();
        let settings = Rect::default();
        assert_eq!(
            watch.step(seen(None), BACKGROUND_TIMEOUT_MS - 1),
            Step::Hide
        );
        assert_eq!(watch.step(seen(Some(settings)), 100), Step::Show(settings));
        assert_eq!(
            watch.step(seen(None), BACKGROUND_TIMEOUT_MS - 1),
            Step::Hide
        );
        assert_eq!(watch.step(seen(None), 1), Step::End);
    }

    #[test]
    fn a_prompt_requires_a_foreground_window_within_five_seconds() {
        for observation in [GONE, seen(None)] {
            let mut watch = Watch::after_prompt();
            assert_eq!(watch.step(observation, 4_999), Step::Hide);
            assert_eq!(watch.step(observation, 1), Step::End);
        }
        let mut watch = Watch::after_prompt();
        assert_eq!(watch.step(GONE, 4_900), Step::Hide);
        assert_eq!(watch.step(seen(Some(Rect::default())), 101), Step::End);
    }

    #[test]
    fn settings_opened_from_the_prompt_keeps_the_guide_until_hidden_or_quit() {
        let mut watch = Watch::after_prompt();
        let settings = Rect::default();
        assert_eq!(watch.step(seen(None), 4_800), Step::Hide);
        assert_eq!(watch.step(seen(Some(settings)), 100), Step::Show(settings));
        assert_eq!(
            watch.step(seen(Some(settings)), 6_000),
            Step::Show(settings)
        );
        let mut hidden = watch;
        assert_eq!(hidden.step(seen(None), BACKGROUND_TIMEOUT_MS), Step::End);
        assert_eq!(watch.step(GONE, 100), Step::End);
    }

    #[test]
    fn screen_recording_uses_the_privacy_pane_url() {
        assert!(PrivacyPane::ScreenRecording
            .url()
            .ends_with("Privacy_ScreenCapture"));
        assert!(PrivacyPane::ScreenRecording.granted(Access::Granted));
        assert!(!PrivacyPane::ScreenRecording.granted(Access::Denied));
    }
}
