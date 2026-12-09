//! Indicators own only stable paint leaves. Layout, event routing and the rest
//! of the shell are retained while their wall-clock phase advances.
use super::frame::{self, FrameDemand};
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, HighlightStyle, Hitbox,
    InspectorElementId, IntoElement, LayoutId, Pixels, SharedString, StyledText, Svg, TextOverflow,
    TextRun, TextStyle, Window,
};
use std::{cell::RefCell, ops::Range, rc::Rc, time::Duration};

use ui_core::host::{Clock, Tick};

use crate::shell::host::ShellHost;

type LabelSample = Rc<dyn Fn(f32) -> (SharedString, Vec<(Range<usize>, HighlightStyle)>)>;

/// The tick an element's animation started at: kept in element state across
/// redraws, so a retained leaf does not restart its phase. A new element
/// starts `elapsed` before `now`.
fn epoch(id: &GlobalElementId, now: Tick, elapsed: Duration, window: &mut Window) -> Tick {
    window.with_element_state(id, |previous: Option<Tick>, _| {
        let micros = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
        let start = previous.unwrap_or(Tick(now.0.saturating_sub(micros)));
        (start, start)
    })
}
fn phase(start: Tick, duration: Duration, now: Tick) -> f32 {
    (now.saturating_duration_since(start).as_secs_f64() / duration.as_secs_f64()).fract() as f32
}

/// Elapsed time of a view-owned infinite animation. The view samples it once
/// per update; a running timeline keeps advancing while retained frames
/// repaint without that view, and a frozen one stays at its sample.
#[derive(Clone)]
pub struct PaintTimeline {
    sampled_ms: f64,
    /// When the view took `sampled_ms`, and the clock paint reads after
    /// it; `None` freezes the timeline.
    running: Option<(Tick, Rc<dyn Clock>)>,
}

impl PaintTimeline {
    pub fn frozen(sampled_ms: f64) -> Self {
        Self {
            sampled_ms,
            running: None,
        }
    }
    /// A timeline sampled at `sampled_at` on `clock`; it runs when that
    /// tick exists.
    pub fn new(sampled_ms: f64, sampled_at: Option<Tick>, clock: &Rc<dyn Clock>) -> Self {
        Self {
            sampled_ms,
            running: sampled_at.map(|at| (at, clock.clone())),
        }
    }
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }
    /// The elapsed time the view sampled for its current update.
    pub fn sampled_ms(&self) -> f64 {
        self.sampled_ms
    }
    /// The elapsed time now, for paint-time sampling.
    pub fn elapsed_ms(&self) -> f64 {
        self.sampled_ms
            + self.running.as_ref().map_or(0.0, |(at, clock)| {
                clock
                    .monotonic()
                    .saturating_duration_since(*at)
                    .as_secs_f64()
                    * 1000.0
            })
    }
}

/// Turn `transform` once every `period_ms`, starting from `base_degrees`.
/// A running timeline samples the angle on every paint, so the spin advances
/// on retained frames that rebuild no view; a frozen one is a static pose.
pub fn spin(
    transform: gpui::Transformed,
    timeline: PaintTimeline,
    period_ms: f64,
    base_degrees: f64,
) -> gpui::Transformed {
    let degrees =
        move |elapsed_ms: f64| (elapsed_ms / period_ms).rem_euclid(1.0) * 360.0 + base_degrees;
    if timeline.is_running() {
        transform.rotate_degrees_on_paint(move || degrees(timeline.elapsed_ms()))
    } else {
        transform.rotate_degrees(degrees(timeline.sampled_ms()))
    }
}

pub fn svg(
    id: impl Into<ElementId>,
    glyph: Svg,
    duration: Duration,
    animate: impl Fn(Svg, f32) -> Svg + 'static,
) -> AnyElement {
    AmbientSvg {
        id: id.into(),
        glyph: Some(glyph),
        duration,
        animate: Rc::new(animate),
        elapsed: Duration::ZERO,
        start: Tick(0),
    }
    .into_any_element()
}
/// Reuse a model-owned timeline when mounting a retained paint leaf. The
/// element epoch survives ordinary view redraws without resetting that phase.
pub fn svg_elapsed(
    id: impl Into<ElementId>,
    glyph: Svg,
    duration: Duration,
    elapsed: Duration,
    animate: impl Fn(Svg, f32) -> Svg + 'static,
) -> AnyElement {
    AmbientSvg {
        id: id.into(),
        glyph: Some(glyph),
        duration,
        animate: Rc::new(animate),
        elapsed,
        start: Tick(0),
    }
    .into_any_element()
}

struct AmbientSvg {
    id: ElementId,
    glyph: Option<Svg>,
    duration: Duration,
    animate: Rc<dyn Fn(Svg, f32) -> Svg>,
    /// How far into its cycle a newly mounted leaf starts.
    elapsed: Duration,
    /// Resolved from element state when layout is requested.
    start: Tick,
}
impl Element for AmbientSvg {
    type RequestLayoutState = ();
    type PrepaintState = Option<Hitbox>;
    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.start = epoch(id.unwrap(), ShellHost::now(cx), self.elapsed, window);
        self.glyph
            .as_mut()
            .unwrap()
            .request_layout(None, inspector, window, cx)
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Hitbox> {
        self.glyph
            .as_mut()
            .unwrap()
            .prepaint(None, inspector, bounds, state, window, cx)
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Option<Hitbox>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let glyph = Rc::new(RefCell::new(self.glyph.take()));
        let hitbox = Rc::new(RefCell::new(hitbox.take()));
        let animate = self.animate.clone();
        let start = self.start;
        let duration = self.duration;
        window.paint_retained(
            Rc::new(move |window, cx| {
                let now = ShellHost::now(cx);
                let mut value = animate(
                    glyph.borrow_mut().take().unwrap(),
                    phase(start, duration, now),
                );
                value.paint(
                    None,
                    None,
                    bounds,
                    &mut (),
                    &mut hitbox.borrow_mut(),
                    window,
                    cx,
                );
                *glyph.borrow_mut() = Some(value);
                // A clock that stands still would hold the same pose forever.
                if !super::lands_at_once() {
                    frame::request(FrameDemand::Ambient, window, cx, false);
                }
            }),
            cx,
        );
    }
}

pub fn label(
    id: impl Into<ElementId>,
    duration: Duration,
    sample: impl Fn(f32) -> (SharedString, Vec<(Range<usize>, HighlightStyle)>) + 'static,
) -> AnyElement {
    let sample: LabelSample = Rc::new(sample);
    let (text, highlights) = sample(0.0);
    AmbientLabel {
        id: id.into(),
        duration,
        sample,
        layout: StyledText::new(text).with_highlights(highlights),
        start: Tick(0),
    }
    .into_any_element()
}
struct AmbientLabel {
    id: ElementId,
    duration: Duration,
    sample: LabelSample,
    layout: StyledText,
    /// Resolved from element state when layout is requested.
    start: Tick,
}
impl Element for AmbientLabel {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.start = epoch(id.unwrap(), ShellHost::now(cx), Duration::ZERO, window);
        self.layout.request_layout(None, inspector, window, cx)
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.layout
            .prepaint(None, inspector, bounds, state, window, cx);
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let sample = self.sample.clone();
        let start = self.start;
        let duration = self.duration;
        // Layout already decided whether the label fits, against the exact
        // width it solved for. Paint keeps that text and only recolors it:
        // re-deciding against the rounded paint bounds ellipsizes labels that
        // fit (`Working` became `Worki…`).
        let laid_out = SharedString::from(
            self.layout
                .layout()
                .text()
                .split('\n')
                .next()
                .unwrap_or("")
                .to_owned(),
        );
        window.paint_retained(
            Rc::new(move |window, cx| {
                let (sampled, highlights) = sample(phase(start, duration, ShellHost::now(cx)));
                let style = window.text_style();
                let runs = laid_out_runs(
                    &laid_out,
                    &sampled,
                    style.text_overflow.as_ref(),
                    &highlights,
                    &style,
                );
                let font_size = style.font_size.to_pixels(window.rem_size());
                let spacing =
                    style.resolved_letter_spacing(window.rem_size(), window.scale_factor());
                let line = window.text_system().shape_line_with_letter_spacing(
                    laid_out.clone(),
                    font_size,
                    &runs,
                    None,
                    spacing,
                );
                let _ = line.paint(
                    bounds.origin,
                    style.line_height_in_pixels(window.rem_size()),
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                );
                // A clock that stands still would hold the same pose forever.
                if !super::lands_at_once() {
                    frame::request(FrameDemand::Ambient, window, cx, false);
                }
            }),
            cx,
        );
    }
}

/// Text runs for one frame of a label whose text layout already settled.
/// `sampled` is the full label the frame colors; `laid_out` is what layout
/// kept of it: all of it, or the kept parts of it around the truncation
/// marker that `overflow` names (at the end, the start or the middle).
/// Highlights apply to the kept parts at their place in `sampled`, and the
/// marker keeps the base style, so no run boundary falls inside its
/// characters.
fn laid_out_runs(
    laid_out: &str,
    sampled: &str,
    overflow: Option<&TextOverflow>,
    highlights: &[(Range<usize>, HighlightStyle)],
    style: &TextStyle,
) -> Vec<TextRun> {
    let mut runs = Vec::new();
    for (segment, sampled_start) in kept_segments(laid_out, sampled, overflow) {
        let Some(sampled_start) = sampled_start else {
            runs.push(style.to_run(segment.len()));
            continue;
        };
        let sampled_end = sampled_start + segment.len();
        let mut offset = sampled_start;
        for (range, highlight) in highlights {
            let start = range.start.max(offset);
            let end = range.end.min(sampled_end);
            if start >= end {
                if range.start >= sampled_end {
                    break;
                }
                continue;
            }
            if start > offset {
                runs.push(style.to_run(start - offset));
            }
            let mut run = style.to_run(end - start);
            if let Some(color) = highlight.color {
                run.color = color;
            }
            runs.push(run);
            offset = end;
        }
        if offset < sampled_end {
            runs.push(style.to_run(sampled_end - offset));
        }
    }
    runs
}

/// Splits `laid_out` into ranges, each with the byte offset in `sampled` it
/// was kept from, or `None` for the truncation marker (and for text that
/// matches no part of `sampled`).
fn kept_segments(
    laid_out: &str,
    sampled: &str,
    overflow: Option<&TextOverflow>,
) -> Vec<(Range<usize>, Option<usize>)> {
    let len = laid_out.len();
    if sampled.starts_with(laid_out) {
        return vec![(0..len, Some(0))];
    }
    let segments = match overflow {
        Some(TextOverflow::Truncate(marker)) => laid_out
            .strip_suffix(marker.as_ref())
            .filter(|head| sampled.starts_with(head))
            .map(|head| vec![(0..head.len(), Some(0)), (head.len()..len, None)]),
        Some(TextOverflow::TruncateStart(marker)) => laid_out
            .strip_prefix(marker.as_ref())
            .filter(|tail| sampled.ends_with(tail))
            .map(|tail| {
                let cut = len - tail.len();
                vec![(0..cut, None), (cut..len, Some(sampled.len() - tail.len()))]
            }),
        Some(TextOverflow::TruncateMiddle(marker)) => laid_out
            .match_indices(marker.as_ref())
            .map(|(at, marker)| (&laid_out[..at], at, at + marker.len()))
            .find(|(head, _, tail_start)| {
                sampled.starts_with(head) && sampled.ends_with(&laid_out[*tail_start..])
            })
            .map(|(_, at, tail_start)| {
                vec![
                    (0..at, Some(0)),
                    (at..tail_start, None),
                    (tail_start..len, Some(sampled.len() - (len - tail_start))),
                ]
            }),
        None => None,
    };
    segments
        .unwrap_or_else(|| vec![(0..len, None)])
        .into_iter()
        .filter(|(range, _)| !range.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::laid_out_runs;
    use gpui::{rgb, HighlightStyle, Hsla, TextOverflow, TextStyle};
    use std::ops::Range;

    fn per_char(text: &str, color: Hsla) -> Vec<(Range<usize>, HighlightStyle)> {
        text.char_indices()
            .map(|(start, c)| {
                (
                    start..start + c.len_utf8(),
                    HighlightStyle {
                        color: Some(color),
                        ..Default::default()
                    },
                )
            })
            .collect()
    }

    #[test]
    fn a_label_that_fits_is_painted_whole_with_every_highlight() {
        let style = TextStyle::default();
        let shimmer: Hsla = rgb(0x123456).into();
        let runs = laid_out_runs(
            "Working",
            "Working",
            Some(&TextOverflow::Truncate("…".into())),
            &per_char("Working", shimmer),
            &style,
        );
        assert_eq!(
            runs.iter().map(|run| run.len).sum::<usize>(),
            "Working".len()
        );
        assert!(runs.iter().all(|run| run.color == shimmer));
    }

    #[test]
    fn a_truncated_label_colors_the_kept_prefix_and_leaves_the_suffix_whole() {
        let style = TextStyle::default();
        let shimmer: Hsla = rgb(0x123456).into();
        let runs = laid_out_runs(
            "Worki…",
            "Working",
            Some(&TextOverflow::Truncate("…".into())),
            &per_char("Working", shimmer),
            &style,
        );
        let lengths: Vec<usize> = runs.iter().map(|run| run.len).collect();
        assert_eq!(lengths, vec![1, 1, 1, 1, 1, "…".len()]);
        assert!(runs[..5].iter().all(|run| run.color == shimmer));
        assert_eq!(runs[5].color, style.color);
    }

    #[test]
    fn only_the_first_line_of_a_multiline_sample_is_colored() {
        let style = TextStyle::default();
        let shimmer: Hsla = rgb(0x123456).into();
        let runs = laid_out_runs(
            "Read",
            "Read\nfile",
            Some(&TextOverflow::Truncate("…".into())),
            &per_char("Read\nfile", shimmer),
            &style,
        );
        assert_eq!(runs.iter().map(|run| run.len).sum::<usize>(), "Read".len());
    }

    #[test]
    fn a_label_truncated_at_the_start_colors_the_kept_tail_at_its_place() {
        let style = TextStyle::default();
        let shimmer: Hsla = rgb(0x123456).into();
        let plain: Hsla = rgb(0x654321).into();
        // Only "ing" is highlighted; the kept tail is "king".
        let mut highlights = per_char("Working", plain);
        for (range, highlight) in &mut highlights {
            if range.start >= 4 {
                highlight.color = Some(shimmer);
            }
        }
        let runs = laid_out_runs(
            "…king",
            "Working",
            Some(&TextOverflow::TruncateStart("…".into())),
            &highlights,
            &style,
        );
        let lengths: Vec<usize> = runs.iter().map(|run| run.len).collect();
        assert_eq!(lengths, vec!["…".len(), 1, 1, 1, 1]);
        assert_eq!(runs[0].color, style.color);
        assert_eq!(runs[1].color, plain);
        assert!(runs[2..].iter().all(|run| run.color == shimmer));
    }

    #[test]
    fn a_label_truncated_in_the_middle_colors_both_kept_parts() {
        let style = TextStyle::default();
        let shimmer: Hsla = rgb(0x123456).into();
        let runs = laid_out_runs(
            "Wo…ng",
            "Working",
            Some(&TextOverflow::TruncateMiddle("…".into())),
            &per_char("Working", shimmer),
            &style,
        );
        let lengths: Vec<usize> = runs.iter().map(|run| run.len).collect();
        assert_eq!(lengths, vec![1, 1, "…".len(), 1, 1]);
        assert_eq!(runs[2].color, style.color);
        assert!(runs
            .iter()
            .enumerate()
            .all(|(index, run)| index == 2 || run.color == shimmer));
    }
}
