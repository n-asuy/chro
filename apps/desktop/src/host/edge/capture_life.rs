//! The region capture window's life, as the shell decides it: the window is
//! shown only once its renderer reports a laid-out, visible layer that covers
//! the screen; it closes when that does not come in time, when the layer is
//! lost, when the page loads again (a reload, or the web content process
//! restarted after a crash), and on Esc, which the shell watches itself so it
//! works even when the renderer does not. A transparent window that covers the
//! screen and takes every click must never outlive its renderer.

use serde::Deserialize;

/// How long the renderer has to report its layer before the window is closed.
#[cfg(target_os = "macos")]
pub const READY_WITHIN_MS: u64 = 1500;

/// How long the renderer may keep an Esc it took (to stop dictating) before a
/// second Esc closes the window anyway.
pub const ESC_HELD_MS: u64 = 300;

/// What the capture renderer reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LayerReport {
    /// Its layer is laid out, visible and covers the viewport.
    Ready,
    /// Its layer stopped being that.
    Lost,
    /// Esc is the renderer's for now (it stops dictation first).
    EscHeld,
    /// Esc is the shell's again.
    EscFree,
}

/// Why a capture window closed without a capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The renderer did not report its layer in time.
    NotReady,
    /// The renderer reported its layer gone.
    Lost,
    /// The page loaded again.
    Reloaded,
}

#[cfg(target_os = "macos")]
impl Failure {
    /// Shown as is in the toolbar's note.
    pub fn reason(self) -> &'static str {
        match self {
            Failure::NotReady => "The capture screen did not come up. Try again.",
            Failure::Lost => "The capture screen stopped showing. Try again.",
            Failure::Reloaded => "The capture screen reloaded. Try again.",
        }
    }
}

/// How a capture window ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The ask was sent; the toolbar already has it.
    #[cfg(target_os = "macos")]
    Sent,
    /// Esc, or a click without a region.
    Cancelled,
    Failed(Failure),
}

/// What the shell does after an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Nothing,
    Show,
    Close(End),
}

/// One capture window's life.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Life {
    shown: bool,
    loads: u32,
    esc_held: bool,
    esc_down: bool,
    /// When an Esc came while the renderer held it.
    esc_waiting_since: Option<u64>,
}

impl Life {
    pub fn shown(&self) -> bool {
        self.shown
    }

    pub fn report(&mut self, report: LayerReport) -> Step {
        match report {
            LayerReport::Ready if self.shown => Step::Nothing,
            LayerReport::Ready => {
                self.shown = true;
                Step::Show
            }
            LayerReport::Lost => Step::Close(End::Failed(Failure::Lost)),
            LayerReport::EscHeld => {
                self.esc_held = true;
                Step::Nothing
            }
            LayerReport::EscFree => {
                self.esc_held = false;
                self.esc_waiting_since = None;
                Step::Nothing
            }
        }
    }

    /// A page load started; the first one is the window's own.
    pub fn page_load(&mut self) -> Step {
        self.loads += 1;
        if self.loads == 1 {
            Step::Nothing
        } else {
            Step::Close(End::Failed(Failure::Reloaded))
        }
    }

    /// The time to report the layer is up.
    pub fn deadline(&self) -> Step {
        if self.shown {
            Step::Nothing
        } else {
            Step::Close(End::Failed(Failure::NotReady))
        }
    }

    /// A sample of the Esc key while the window lives.
    pub fn escape(&mut self, down: bool, now_ms: u64) -> Step {
        let pressed = down && !self.esc_down;
        self.esc_down = down;
        if !pressed || !self.shown {
            return Step::Nothing;
        }
        if !self.esc_held {
            return Step::Close(End::Cancelled);
        }
        match self.esc_waiting_since {
            Some(since) if now_ms.saturating_sub(since) >= ESC_HELD_MS => {
                Step::Close(End::Cancelled)
            }
            Some(_) => Step::Nothing,
            None => {
                self.esc_waiting_since = Some(now_ms);
                Step::Nothing
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown() -> Life {
        let mut life = Life::default();
        assert_eq!(life.page_load(), Step::Nothing);
        assert_eq!(life.report(LayerReport::Ready), Step::Show);
        life
    }

    #[test]
    fn the_window_shows_only_when_the_layer_is_reported_ready() {
        let mut life = Life::default();
        assert_eq!(life.page_load(), Step::Nothing);
        assert!(!life.shown());
        assert_eq!(life.report(LayerReport::Ready), Step::Show);
        assert!(life.shown());
        // Reported again (after an update): nothing more to do.
        assert_eq!(life.report(LayerReport::Ready), Step::Nothing);
    }

    #[test]
    fn no_report_in_time_closes_it_as_not_ready() {
        let life = Life::default();
        assert_eq!(life.deadline(), Step::Close(End::Failed(Failure::NotReady)));
        assert_eq!(shown().deadline(), Step::Nothing);
    }

    #[test]
    fn a_lost_layer_closes_it_shown_or_not() {
        assert_eq!(
            Life::default().report(LayerReport::Lost),
            Step::Close(End::Failed(Failure::Lost))
        );
        assert_eq!(
            shown().report(LayerReport::Lost),
            Step::Close(End::Failed(Failure::Lost))
        );
    }

    #[test]
    fn a_second_page_load_closes_it() {
        let mut life = shown();
        assert_eq!(
            life.page_load(),
            Step::Close(End::Failed(Failure::Reloaded))
        );
        let mut loading = Life::default();
        loading.page_load();
        assert_eq!(
            loading.page_load(),
            Step::Close(End::Failed(Failure::Reloaded))
        );
    }

    #[test]
    fn esc_closes_it_once_per_press() {
        let mut life = shown();
        assert_eq!(life.escape(false, 0), Step::Nothing);
        assert_eq!(life.escape(true, 8), Step::Close(End::Cancelled));
        // Still down: the same press.
        assert_eq!(life.escape(true, 16), Step::Nothing);
    }

    #[test]
    fn esc_does_nothing_before_the_window_shows() {
        let mut life = Life::default();
        assert_eq!(life.escape(true, 0), Step::Nothing);
    }

    #[test]
    fn a_held_esc_is_the_renderers_until_a_second_press_after_a_while() {
        let mut life = shown();
        life.report(LayerReport::EscHeld);
        assert_eq!(life.escape(true, 100), Step::Nothing);
        assert_eq!(life.escape(false, 150), Step::Nothing);
        // Too soon: still the renderer's.
        assert_eq!(life.escape(true, 200), Step::Nothing);
        assert_eq!(life.escape(false, 250), Step::Nothing);
        // The renderer never let go: the shell closes.
        assert_eq!(
            life.escape(true, 100 + ESC_HELD_MS),
            Step::Close(End::Cancelled)
        );
    }

    #[test]
    fn a_renderer_that_lets_go_of_esc_gives_it_back() {
        let mut life = shown();
        life.report(LayerReport::EscHeld);
        assert_eq!(life.escape(true, 0), Step::Nothing);
        life.escape(false, 50);
        life.report(LayerReport::EscFree);
        assert_eq!(life.escape(true, 60), Step::Close(End::Cancelled));
    }
}
