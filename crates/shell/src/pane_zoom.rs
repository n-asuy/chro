//! Content zoom for the focused pane: which surface a Zoom In, Zoom Out or
//! Actual Size command reaches, and how each surface steps its scale.
//!
//! The window chrome (tab bars, sidebar, toolbars) never scales. Only the
//! content the user is looking at does, so the panes beside it keep their room.
//! Everything here is independent of GPUI, so the rules are tested directly.

use editor_view::{MediaViewer, MediaViewerTransform, ZoomPolicy};

/// One step of the View menu's zoom group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomCommand {
    In,
    Out,
    Reset,
}

/// The surface a zoom command reaches, in dispatch priority order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomTarget {
    /// The expanded Mermaid diagram covers the panes, so it takes every zoom.
    MermaidModal,
    /// A code or Markdown editor: the editor font size setting.
    Editor,
    /// An image, PDF or video viewer: its own transform.
    Media,
    /// A rendered HTML file: the preview page's scale.
    HtmlPreview,
    /// A browser tab: the page's scale.
    Browser,
    /// A terminal tab: its session steps the terminal font and PTY grid.
    Terminal,
    /// A file with nothing to scale (an audio player).
    Unscalable,
    /// The transcript, and the fallback for every other tab.
    Conversation,
}

/// What the focused pane's active tab shows, as far as zoom cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveContent {
    File {
        media: Option<MediaViewer>,
        html_preview: bool,
    },
    Browser,
    Terminal,
    /// A session, an empty pane, or any other tab.
    Other,
}

/// The surface a zoom command applies to. The expanded Mermaid diagram wins
/// over every pane, as it is drawn above them.
pub fn zoom_target(mermaid_modal_open: bool, active: ActiveContent) -> ZoomTarget {
    if mermaid_modal_open {
        return ZoomTarget::MermaidModal;
    }
    match active {
        ActiveContent::File {
            media: Some(MediaViewer::Image | MediaViewer::Pdf | MediaViewer::Video),
            ..
        } => ZoomTarget::Media,
        ActiveContent::File {
            media: Some(MediaViewer::Audio),
            ..
        } => ZoomTarget::Unscalable,
        ActiveContent::File {
            media: None,
            html_preview: true,
        } => ZoomTarget::HtmlPreview,
        ActiveContent::File { media: None, .. } => ZoomTarget::Editor,
        ActiveContent::Browser => ZoomTarget::Browser,
        ActiveContent::Terminal => ZoomTarget::Terminal,
        ActiveContent::Other => ZoomTarget::Conversation,
    }
}

/// The expanded Mermaid diagram: 25% to 400%, a quarter larger per step.
pub const MERMAID_ZOOM: ZoomPolicy = editor_view::DIAGRAM_ZOOM;

/// A web page (browser tab or rendered HTML file): 50% to 300% in 10% steps,
/// the range and step browsers use.
pub const PAGE_ZOOM: ZoomPolicy = editor_view::BROWSER_ZOOM;

/// Applies `command` to a scale under `policy`. Reset returns to 100%. The
/// result is rounded to a tenth of a percent, so additive steps land on the
/// values they name (110%, not 110.00000000000001%).
pub fn step_scale(policy: ZoomPolicy, scale: f32, command: ZoomCommand) -> f32 {
    let mut transform = MediaViewerTransform {
        scale,
        rotation_degrees: 0,
    };
    match command {
        ZoomCommand::In => transform.zoom_in(policy),
        ZoomCommand::Out => transform.zoom_out(policy),
        ZoomCommand::Reset => transform.reset(),
    }
    (transform.scale * 1000.0).round() / 1000.0
}

/// Whether `scale` already sits at the end `command` moves toward, so the
/// matching button is disabled.
pub fn at_limit(policy: ZoomPolicy, scale: f32, command: ZoomCommand) -> bool {
    match command {
        ZoomCommand::In => scale >= policy.max,
        ZoomCommand::Out => scale <= policy.min,
        ZoomCommand::Reset => (scale - 1.0).abs() < f32::EPSILON,
    }
}

/// The scale as the toolbar shows it: `1.25` is "125%".
pub fn percent_label(scale: f32) -> String {
    format!("{}%", (scale * 100.0).round())
}

/// The transcript's type scale. Text reflows, so it moves in fixed steps
/// that each keep the body size on a readable value (14 px × 0.85 ≈ 12 px up
/// to 14 px × 1.5 = 21 px) rather than continuously.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConversationScale(f32);

impl ConversationScale {
    pub const STEPS: [f32; 7] = [0.85, 0.9, 1.0, 1.1, 1.25, 1.4, 1.5];

    pub const fn get(self) -> f32 {
        self.0
    }

    /// `base` (a size at 100%) at this scale.
    pub fn apply(self, base: f32) -> f32 {
        base * self.0
    }

    /// The next step up or down, or 100% on reset. A scale between steps
    /// moves to the nearest step in the command's direction.
    pub fn step(self, command: ZoomCommand) -> Self {
        let steps = Self::STEPS;
        let next = match command {
            ZoomCommand::Reset => 1.0,
            ZoomCommand::In => steps
                .iter()
                .copied()
                .find(|step| *step > self.0 + f32::EPSILON)
                .unwrap_or(steps[steps.len() - 1]),
            ZoomCommand::Out => steps
                .iter()
                .rev()
                .copied()
                .find(|step| *step < self.0 - f32::EPSILON)
                .unwrap_or(steps[0]),
        };
        Self(next)
    }
}

impl Default for ConversationScale {
    fn default() -> Self {
        Self(1.0)
    }
}

/// The scale factor of one magnify (pinch) event: its delta is the change in
/// magnification, 0.1 for 10% larger. A delta at or below -1 would flip or
/// collapse the content, so the factor never drops under a twentieth.
pub fn magnify_factor(delta: f32) -> f32 {
    (1.0 + delta).max(0.05)
}

/// The scroll offset that keeps the content point under `anchor` in place
/// when the content scales by `ratio`. `scroll` is how far the content is
/// scrolled (positive), `anchor` the pointer's position in the viewport and
/// `inset` the padding before the scaled content starts.
pub fn anchored_scroll(scroll: f32, anchor: f32, inset: f32, ratio: f32) -> f32 {
    ((scroll + anchor - inset) * ratio + inset - anchor).max(0.0)
}

/// The zoom command a key chord with the platform modifier (Command on
/// macOS, Control elsewhere) names. `key` is the character the key types
/// with Shift but without the platform modifier, so `+` (Shift-`=` on a US
/// layout) and `=` (Shift-`-` on a JIS layout) both zoom in. Any other
/// modifier leaves the chord alone.
pub fn zoom_shortcut(key: &str, platform: bool, control: bool, alt: bool) -> Option<ZoomCommand> {
    if !platform || control || alt {
        return None;
    }
    match key {
        "=" | "+" => Some(ZoomCommand::In),
        "-" | "_" => Some(ZoomCommand::Out),
        "0" => Some(ZoomCommand::Reset),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(media: Option<MediaViewer>, html_preview: bool) -> ActiveContent {
        ActiveContent::File {
            media,
            html_preview,
        }
    }

    #[test]
    fn the_expanded_mermaid_diagram_takes_zoom_over_every_pane() {
        for active in [
            file(None, false),
            file(Some(MediaViewer::Image), false),
            ActiveContent::Browser,
            ActiveContent::Terminal,
            ActiveContent::Other,
        ] {
            assert_eq!(zoom_target(true, active), ZoomTarget::MermaidModal);
        }
    }

    #[test]
    fn each_pane_content_names_its_own_zoom_target() {
        assert_eq!(zoom_target(false, file(None, false)), ZoomTarget::Editor);
        assert_eq!(
            zoom_target(false, file(None, true)),
            ZoomTarget::HtmlPreview
        );
        for viewer in [MediaViewer::Image, MediaViewer::Pdf, MediaViewer::Video] {
            assert_eq!(
                zoom_target(false, file(Some(viewer), false)),
                ZoomTarget::Media
            );
        }
        assert_eq!(
            zoom_target(false, file(Some(MediaViewer::Audio), false)),
            ZoomTarget::Unscalable
        );
        assert_eq!(
            zoom_target(false, ActiveContent::Browser),
            ZoomTarget::Browser
        );
        assert_eq!(
            zoom_target(false, ActiveContent::Terminal),
            ZoomTarget::Terminal
        );
        assert_eq!(
            zoom_target(false, ActiveContent::Other),
            ZoomTarget::Conversation
        );
    }

    #[test]
    fn mermaid_zoom_multiplies_by_a_quarter_within_its_range() {
        assert_eq!(step_scale(MERMAID_ZOOM, 1.0, ZoomCommand::In), 1.25);
        assert_eq!(step_scale(MERMAID_ZOOM, 1.25, ZoomCommand::Out), 1.0);
        assert_eq!(step_scale(MERMAID_ZOOM, 1.0, ZoomCommand::Out), 0.8);
        assert_eq!(step_scale(MERMAID_ZOOM, 3.5, ZoomCommand::In), 4.0);
        assert_eq!(step_scale(MERMAID_ZOOM, 0.3, ZoomCommand::Out), 0.25);
        assert_eq!(step_scale(MERMAID_ZOOM, 2.44, ZoomCommand::Reset), 1.0);
    }

    #[test]
    fn page_zoom_adds_tenths_and_lands_on_round_values() {
        let mut scale = 1.0;
        for _ in 0..5 {
            scale = step_scale(PAGE_ZOOM, scale, ZoomCommand::In);
        }
        assert_eq!(scale, 1.5);
        assert_eq!(percent_label(scale), "150%");
        for _ in 0..40 {
            scale = step_scale(PAGE_ZOOM, scale, ZoomCommand::In);
        }
        assert_eq!(scale, 3.0);
        for _ in 0..40 {
            scale = step_scale(PAGE_ZOOM, scale, ZoomCommand::Out);
        }
        assert_eq!(scale, 0.5);
        assert_eq!(step_scale(PAGE_ZOOM, scale, ZoomCommand::Reset), 1.0);
    }

    #[test]
    fn limits_disable_the_button_that_cannot_move() {
        assert!(at_limit(MERMAID_ZOOM, 4.0, ZoomCommand::In));
        assert!(!at_limit(MERMAID_ZOOM, 4.0, ZoomCommand::Out));
        assert!(at_limit(MERMAID_ZOOM, 0.25, ZoomCommand::Out));
        assert!(at_limit(MERMAID_ZOOM, 1.0, ZoomCommand::Reset));
        assert!(!at_limit(MERMAID_ZOOM, 1.25, ZoomCommand::Reset));
    }

    #[test]
    fn conversation_scale_walks_its_steps_and_stops_at_the_ends() {
        let mut scale = ConversationScale::default();
        let mut seen = vec![scale.get()];
        for _ in 0..8 {
            scale = scale.step(ZoomCommand::In);
            seen.push(scale.get());
        }
        assert_eq!(seen, [1.0, 1.1, 1.25, 1.4, 1.5, 1.5, 1.5, 1.5, 1.5]);
        for _ in 0..8 {
            scale = scale.step(ZoomCommand::Out);
        }
        assert_eq!(scale.get(), 0.85);
        assert_eq!(scale.step(ZoomCommand::Reset), ConversationScale::default());
        assert_eq!(ConversationScale(1.2).step(ZoomCommand::In).get(), 1.25);
        assert_eq!(ConversationScale(1.2).step(ZoomCommand::Out).get(), 1.1);
        assert_eq!(ConversationScale(1.25).apply(14.0), 17.5);
    }

    #[test]
    fn a_magnify_delta_scales_by_its_own_amount() {
        assert_eq!(magnify_factor(0.1), 1.1);
        assert_eq!(magnify_factor(-0.2), 0.8);
        assert_eq!(magnify_factor(-3.0), 0.05);
    }

    #[test]
    fn anchored_scroll_keeps_the_point_under_the_pointer() {
        // A point 100 px into the content, under a pointer 60 px into the
        // viewport with the content scrolled 40 px, stays under the pointer
        // after doubling: it now sits 200 px in, so the scroll becomes 140.
        assert_eq!(anchored_scroll(40.0, 60.0, 0.0, 2.0), 140.0);
        // The inset before the content does not scale.
        assert_eq!(anchored_scroll(0.0, 124.0, 24.0, 2.0), 100.0);
        // Zooming out past the start clamps to the top.
        assert_eq!(anchored_scroll(0.0, 100.0, 24.0, 0.5), 0.0);
    }

    #[test]
    fn zoom_chords_cover_shifted_and_layout_specific_keys() {
        assert_eq!(
            zoom_shortcut("=", true, false, false),
            Some(ZoomCommand::In)
        );
        assert_eq!(
            zoom_shortcut("+", true, false, false),
            Some(ZoomCommand::In)
        );
        assert_eq!(
            zoom_shortcut("-", true, false, false),
            Some(ZoomCommand::Out)
        );
        assert_eq!(
            zoom_shortcut("_", true, false, false),
            Some(ZoomCommand::Out)
        );
        assert_eq!(
            zoom_shortcut("0", true, false, false),
            Some(ZoomCommand::Reset)
        );
        assert_eq!(zoom_shortcut("=", false, false, false), None);
        assert_eq!(zoom_shortcut("=", true, true, false), None);
        assert_eq!(zoom_shortcut("=", true, false, true), None);
        assert_eq!(zoom_shortcut("9", true, false, false), None);
    }
}
