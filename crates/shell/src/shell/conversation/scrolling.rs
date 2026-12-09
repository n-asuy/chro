//! Pixel policies shared by transcript scrolling and its navigation rail.

pub(super) fn follow_tail(
    following: bool,
    previous: f32,
    current: f32,
    maximum: f32,
    tolerance: f32,
) -> bool {
    if current < previous {
        false
    } else if current > previous {
        current + tolerance >= maximum
    } else {
        following
    }
}

pub(super) fn follow_tail_after_layout(
    following: bool,
    previous: f32,
    current: f32,
    maximum: f32,
    tolerance: f32,
    viewport_changed: bool,
) -> bool {
    if viewport_changed {
        following
    } else {
        follow_tail(following, previous, current, maximum, tolerance)
    }
}

/// The row a session lands on when the reader switches to it: its newest
/// prompt, so the latest question and the start of its answer are in view.
/// Rows are given as "is a user prompt" flags in transcript order.
pub(super) fn latest_prompt_row(prompts: impl IntoIterator<Item = bool>) -> Option<usize> {
    prompts
        .into_iter()
        .enumerate()
        .filter_map(|(row, prompt)| prompt.then_some(row))
        .last()
}

/// While landing, following is a property of the position rather than of the
/// reader's travel: the list clamps a short newest turn to the bottom, and
/// that tab keeps following a live run the way a bottom-pinned tab does.
pub(super) fn landing_follows_tail(top: f32, maximum: f32, tolerance: f32) -> bool {
    top + tolerance >= maximum
}

/// What one painted transcript frame knows about the reader's position.
#[derive(Clone, Copy)]
pub(super) struct ScrollFrame {
    pub previous_top: f32,
    pub top: f32,
    /// Following as the shell last recorded it.
    pub reported_following: bool,
    pub following: bool,
    /// The first frame after a tab switch or restore, before any travel.
    pub baseline_reset: bool,
}

/// Whether a frame carries news for the shell. Reporting is not free: it
/// notifies the navigation rail, which dirties the window and schedules
/// another frame, so reporting idle frames redraws at display rate forever.
pub(super) fn scroll_report_due(frame: ScrollFrame) -> bool {
    frame.baseline_reset
        || frame.top != frame.previous_top
        || frame.following != frame.reported_following
}

pub(super) fn scroll_max(content_height: f32, viewport_height: f32, padding: f32) -> f32 {
    (content_height + padding - viewport_height).max(0.0)
}

pub(super) fn near_history_start(top: f32) -> bool {
    top <= 72.0
}

/// Which turns the reader can see. A turn runs from its prompt's top to the
/// next prompt's top (the last one runs to the end), with tops measured from
/// the viewport top; unmeasured prompts sit at an infinity on their side.
pub(super) fn visible_turns(headers: &[(usize, f32)], viewport: f32) -> Vec<bool> {
    headers
        .iter()
        .enumerate()
        .map(|(index, (_, top))| {
            let end = headers
                .get(index + 1)
                .map_or(f32::INFINITY, |(_, next)| *next);
            *top < viewport && end > 0.0
        })
        .collect()
}

/// Rail tick geometry, in points.
pub(super) const RAIL_TICK_WIDTH: f32 = 6.0;
pub(super) const RAIL_TICK_HEIGHT: f32 = 2.0;
pub(super) const RAIL_PITCH: f32 = 10.0;
/// The closest two painted marks may sit and still read as separate ticks.
const RAIL_INK_PITCH: f32 = 4.0;
/// Widths of the hovered tick and its neighbours, by distance in ticks.
const RAIL_MAGNIFIED_WIDTHS: [f32; 4] = [26.0, 20.0, 14.0, 10.0];

/// The rail lives in the gutter beside the centred text column. Once the pane
/// is too narrow for the gutter to hold `footprint`, the ticks would paint
/// over the transcript, so the rail is not shown at all.
pub(super) fn rail_fits_gutter(viewport_width: f32, column_width: f32, footprint: f32) -> bool {
    (viewport_width - column_width) * 0.5 >= footprint
}

/// Ticks keep a fixed pitch until the rail would outgrow `available`, then
/// close up without limit: the rail is a fixed-height map of the
/// conversation, like a scrollbar, and never grows past its share.
pub(super) fn rail_pitch(count: usize, available: f32) -> f32 {
    if count == 0 {
        return RAIL_PITCH;
    }
    (available.max(0.0) / count as f32).min(RAIL_PITCH)
}

/// The turns each painted mark stands for. Below the ink pitch consecutive
/// turns share one mark, so a dense rail paints at most one mark per
/// `RAIL_INK_PITCH` however many turns it maps.
pub(super) fn rail_marks(count: usize, pitch: f32) -> impl Iterator<Item = std::ops::Range<usize>> {
    let stride = if pitch > 0.0 && pitch < RAIL_INK_PITCH {
        (RAIL_INK_PITCH / pitch).ceil() as usize
    } else {
        1
    };
    (0..count)
        .step_by(stride)
        .map(move |start| start..(start + stride).min(count))
}

pub(super) fn rail_tick_at(count: usize, pitch: f32, local_y: f32) -> Option<usize> {
    if !local_y.is_finite() || local_y < 0.0 || pitch <= 0.0 {
        return None;
    }
    let index = (local_y / pitch).floor() as usize;
    (index < count).then_some(index)
}

/// A tick's width: the hovered tick and its neighbours swell like a dock.
pub(super) fn rail_tick_width(index: usize, hovered: Option<usize>) -> f32 {
    hovered
        .and_then(|hovered| RAIL_MAGNIFIED_WIDTHS.get(index.abs_diff(hovered)).copied())
        .unwrap_or(RAIL_TICK_WIDTH)
}

/// Gap between the viewport's top edge and the pinned request bubble.
const STICKY_HEADER_INSET: f32 = 8.0;

/// Resting offset of the pinned request copy from the viewport top. The copy
/// carries the row's own top padding, so that padding is pulled above the edge
/// minus the inset. A row pins once its header crosses this same line, so the
/// hand-off from row to pinned copy does not move the bubble.
pub(super) fn sticky_rest(row_padding: f32) -> f32 {
    STICKY_HEADER_INSET - row_padding
}

pub(super) fn sticky_top(rest: f32, height: f32, next_top: Option<f32>) -> f32 {
    next_top.map_or(rest, |next| rest.min(next - height))
}

pub(super) fn navigation_target(header_top: f32) -> f32 {
    (header_top - 8.0).max(0.0)
}

pub(super) fn center_target(top: f32, height: f32, viewport: f32) -> f32 {
    (top + (height - viewport) * 0.5).max(0.0)
}

pub(super) fn navigation_duration_ms(distance: f32) -> u64 {
    (200.0 + distance.abs() * 0.15).clamp(200.0, 500.0) as u64
}

pub(super) fn keyboard_target(current: f32, delta: f32, maximum: f32) -> f32 {
    (current + delta).clamp(0.0, maximum)
}

pub(super) fn keyboard_position(from: f32, to: f32, progress: f32) -> f32 {
    let progress = progress.clamp(0.0, 1.0);
    from + (to - from) * (1.0 - (1.0 - progress).powi(3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_that_moved_nothing_reports_nothing() {
        // Reporting an idle frame notifies the navigation rail, which dirties
        // the window and schedules the next frame: a redraw loop at display rate.
        assert!(!scroll_report_due(ScrollFrame {
            previous_top: 420.0,
            top: 420.0,
            reported_following: true,
            following: true,
            baseline_reset: false,
        }));
    }

    #[test]
    fn travel_following_changes_and_baseline_resets_are_reported() {
        let idle = ScrollFrame {
            previous_top: 420.0,
            top: 420.0,
            reported_following: false,
            following: false,
            baseline_reset: false,
        };
        assert!(scroll_report_due(ScrollFrame { top: 421.0, ..idle }));
        assert!(scroll_report_due(ScrollFrame {
            following: true,
            ..idle
        }));
        assert!(scroll_report_due(ScrollFrame {
            baseline_reset: true,
            ..idle
        }));
    }

    #[test]
    fn follow_tail_requires_downward_travel_and_fifty_pixel_proximity() {
        assert!(!follow_tail(true, 900.0, 899.0, 900.0, 50.0));
        assert!(!follow_tail(false, 800.0, 849.0, 900.0, 50.0));
        assert!(follow_tail(false, 800.0, 850.0, 900.0, 50.0));
        assert!(!follow_tail(false, 850.0, 850.0, 900.0, 50.0));
        assert!(follow_tail(true, 900.0, 900.0, 900.0, 50.0));
    }

    #[test]
    fn viewport_reflow_preserves_following_without_counting_as_upward_input() {
        assert!(follow_tail_after_layout(
            true, 900.0, 500.0, 500.0, 50.0, true
        ));
        assert!(follow_tail_after_layout(
            true, 500.0, 900.0, 900.0, 50.0, true
        ));
        assert!(!follow_tail_after_layout(
            true, 900.0, 899.0, 900.0, 50.0, false
        ));
        assert!(follow_tail_after_layout(
            false, 800.0, 850.0, 900.0, 50.0, false
        ));
    }

    #[test]
    fn viewport_reflow_does_not_recapture_a_detached_reader() {
        assert!(!follow_tail_after_layout(
            false, 900.0, 500.0, 500.0, 50.0, true
        ));
        assert!(!follow_tail_after_layout(
            false, 500.0, 900.0, 900.0, 50.0, true
        ));
        assert!(!follow_tail_after_layout(
            false, 900.0, 900.0, 900.0, 50.0, true
        ));
    }

    #[test]
    fn a_switched_session_lands_on_its_newest_prompt() {
        assert_eq!(
            latest_prompt_row([true, false, true, false, false]),
            Some(2)
        );
        assert_eq!(latest_prompt_row([false, false, true]), Some(2));
        assert_eq!(latest_prompt_row([false, false]), None);
        assert_eq!(latest_prompt_row([]), None);
    }

    #[test]
    fn a_landing_follows_the_tail_only_when_the_newest_turn_fits() {
        // A short newest turn clamps the landing to the bottom: keep following.
        assert!(landing_follows_tail(900.0, 900.0, 50.0));
        assert!(landing_follows_tail(851.0, 900.0, 50.0));
        // A long newest turn leaves its answer below the viewport: stay put.
        assert!(!landing_follows_tail(400.0, 900.0, 50.0));
    }

    #[test]
    fn bottom_distance_includes_padding_without_creating_false_overflow() {
        assert_eq!(scroll_max(100.0, 600.0, 500.0), 0.0);
        assert_eq!(scroll_max(580.0, 600.0, 40.0), 20.0);
        assert_eq!(scroll_max(1000.0, 600.0, 40.0), 440.0);
    }

    #[test]
    fn history_uses_pixels_including_the_boundary() {
        assert!(near_history_start(72.0));
        assert!(!near_history_start(72.01));
        assert!(near_history_start(0.0));
    }

    #[test]
    fn a_turn_is_visible_while_any_part_of_it_is_in_the_viewport() {
        // The first turn ended above the viewport; the second runs into it
        // from above; the third starts inside it; the fourth is below.
        let headers = [(1, -900.0), (4, -300.0), (9, 200.0), (12, 700.0)];
        assert_eq!(
            visible_turns(&headers, 600.0),
            vec![false, true, true, false]
        );
        // A turn that ends exactly at the viewport top is out of view.
        assert_eq!(
            visible_turns(&[(1, -50.0), (2, 0.0)], 600.0),
            vec![false, true]
        );
        // Unmeasured prompts are off screen on their side.
        assert_eq!(
            visible_turns(
                &[(1, f32::NEG_INFINITY), (2, -5.0), (3, f32::INFINITY)],
                600.0
            ),
            vec![false, true, false]
        );
        // The strip above a prompt near the top is the previous turn's tail.
        assert_eq!(
            visible_turns(&[(1, -400.0), (2, 10.0)], 600.0),
            vec![true, true]
        );
        assert!(visible_turns(&[], 600.0).is_empty());
    }

    #[test]
    fn the_rail_shows_only_when_the_gutter_beside_the_column_holds_it() {
        assert!(rail_fits_gutter(1200.0, 764.0, 53.0));
        assert!(rail_fits_gutter(764.0 + 2.0 * 53.0, 764.0, 53.0));
        assert!(!rail_fits_gutter(764.0 + 2.0 * 53.0 - 1.0, 764.0, 53.0));
        // Narrower than the column: the text spans the pane, no gutter at all.
        assert!(!rail_fits_gutter(700.0, 764.0, 53.0));
        // Not laid out yet.
        assert!(!rail_fits_gutter(0.0, 764.0, 53.0));
    }

    #[test]
    fn rail_ticks_keep_their_pitch_until_the_rail_runs_out_of_room() {
        assert_eq!(rail_pitch(12, 600.0), RAIL_PITCH);
        assert_eq!(rail_pitch(100, 600.0), 6.0);
        assert_eq!(rail_pitch(0, 600.0), RAIL_PITCH);
    }

    #[test]
    fn a_long_conversation_never_grows_the_rail_past_its_share() {
        for count in [1_000, 5_000, 100_000] {
            assert!(rail_pitch(count, 600.0) * count as f32 <= 600.0 + 1e-3);
        }
        assert_eq!(rail_pitch(10, 0.0), 0.0);
        assert_eq!(rail_pitch(10, -5.0), 0.0);
    }

    #[test]
    fn every_turn_stays_addressable_at_fractional_pitch() {
        assert_eq!(rail_tick_at(1_000, 0.6, 0.0), Some(0));
        assert_eq!(rail_tick_at(1_000, 0.6, 599.9), Some(999));
        assert_eq!(rail_tick_at(1_000, 0.6, 601.0), None);
        assert_eq!(rail_tick_at(3, 4.25, 4.249), Some(0));
        assert_eq!(rail_tick_at(3, 4.25, 4.25), Some(1));
        assert_eq!(rail_tick_at(3, 4.25, -0.01), None);
        assert_eq!(rail_tick_at(3, 0.0, 1.0), None);
    }

    #[test]
    fn sparse_ticks_each_paint_their_own_mark() {
        assert_eq!(
            rail_marks(3, RAIL_PITCH).collect::<Vec<_>>(),
            vec![0..1, 1..2, 2..3]
        );
        assert_eq!(rail_marks(0, RAIL_PITCH).count(), 0);
    }

    #[test]
    fn dense_ticks_share_marks_so_ink_is_bounded_by_height_not_turns() {
        let pitch = rail_pitch(1_000, 600.0);
        let marks = rail_marks(1_000, pitch).collect::<Vec<_>>();
        // Consecutive, covering every turn once, and spaced no closer than
        // the ink pitch.
        assert_eq!(marks.first().map(|m| m.start), Some(0));
        assert_eq!(marks.last().map(|m| m.end), Some(1_000));
        assert!(marks.windows(2).all(|pair| pair[0].end == pair[1].start));
        assert!(marks
            .iter()
            .all(|m| m.len() as f32 * pitch >= RAIL_INK_PITCH - 1e-3 || m.end == 1_000));
        assert!(marks.len() as f32 <= 600.0 / RAIL_INK_PITCH + 1.0);
        assert_eq!(rail_marks(100_000, rail_pitch(100_000, 600.0)).count(), 150);
    }

    #[test]
    fn the_hovered_tick_and_three_neighbours_each_side_swell() {
        let widths = (0..9)
            .map(|index| rail_tick_width(index, Some(4)))
            .collect::<Vec<_>>();
        assert_eq!(
            widths,
            vec![6.0, 10.0, 14.0, 20.0, 26.0, 20.0, 14.0, 10.0, 6.0]
        );
        assert_eq!(rail_tick_width(4, None), RAIL_TICK_WIDTH);
    }

    #[test]
    fn sticky_header_pins_then_yields_to_the_next_header() {
        let rest = sticky_rest(20.0);
        assert_eq!(sticky_top(rest, 100.0, None), rest);
        assert_eq!(sticky_top(rest, 100.0, Some(150.0)), rest);
        assert_eq!(sticky_top(rest, 100.0, Some(60.0)), -40.0);
        assert_eq!(sticky_top(rest, 100.0, Some(0.0)), -100.0);
    }

    #[test]
    fn pinned_bubble_rests_below_the_viewport_edge() {
        for row_padding in [12.0, 20.0] {
            let bubble_top = sticky_rest(row_padding) + row_padding;
            assert_eq!(bubble_top, STICKY_HEADER_INSET);
            assert!(bubble_top > 0.0);
        }
    }

    #[test]
    fn navigation_and_find_have_distinct_alignment_targets() {
        assert_eq!(navigation_target(100.0), 92.0);
        assert_eq!(navigation_target(4.0), 0.0);
        assert_eq!(center_target(500.0, 100.0, 400.0), 350.0);
        assert_eq!(center_target(10.0, 100.0, 400.0), 0.0);
        assert_eq!(navigation_duration_ms(0.0), 200);
        assert_eq!(navigation_duration_ms(10000.0), 500);
        assert!(navigation_duration_ms(500.0) > 200);
    }

    #[test]
    fn keyboard_retarget_starts_at_the_sampled_position() {
        let current = keyboard_position(0.0, 40.0, 0.5);
        assert!(current > 20.0 && current < 40.0);
        assert_eq!(keyboard_position(current, current + 40.0, 0.0), current);
        assert_eq!(
            keyboard_position(current, current + 40.0, 1.0),
            current + 40.0
        );
        assert_eq!(keyboard_target(current, 40.0, 50.0), 50.0);
        assert_eq!(keyboard_target(current, -100.0, 50.0), 0.0);
    }
}
