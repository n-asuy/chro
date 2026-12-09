use std::ops::Range;

pub fn selected_ranges(selected: &[bool]) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (index, selected) in selected.iter().copied().enumerate() {
        if !selected {
            continue;
        }
        if let Some(last) = ranges.last_mut().filter(|last| last.end == index) {
            last.end += 1;
        } else {
            ranges.push(index..index + 1);
        }
    }
    ranges
}

use super::tween::ValueTween;
use super::{framer_ease_out, framer_spring_no_bounce_progress, Motion};
use gpui::prelude::*;
use gpui::{div, px, App, ElementId, Rgba, Window};
use ui_core::host::Tick;

pub struct SelectionTarget {
    pub rows: Range<usize>,
    pub rect: [f32; 4],
}

struct SelectionShape {
    key: u64,
    rows: Range<usize>,
    geometry: ValueTween<4>,
    opacity: ValueTween<1>,
    exiting: bool,
}

#[derive(Default)]
struct SelectionState {
    shapes: Vec<SelectionShape>,
    sequence: u64,
}

impl SelectionState {
    fn sync(&mut self, targets: &[SelectionTarget], opacity: f32, now: Tick) {
        let mut previous = std::mem::take(&mut self.shapes);
        previous.retain(|shape| !shape.exiting || shape.opacity.value(now)[0] > 0.0);
        let mut claimed = std::collections::HashSet::new();
        let spring = Motion::new(160, framer_spring_no_bounce_progress);
        for target in targets {
            let overlap = |shape: &SelectionShape| {
                shape
                    .rows
                    .end
                    .min(target.rows.end)
                    .saturating_sub(shape.rows.start.max(target.rows.start))
            };
            let matched = previous
                .iter()
                .enumerate()
                .filter(|(_, shape)| !claimed.contains(&shape.key) && overlap(shape) > 0)
                .max_by_key(|(_, shape)| (overlap(shape), std::cmp::Reverse(shape.key)))
                .map(|(index, _)| index)
                .or_else(|| {
                    previous
                        .iter()
                        .enumerate()
                        .filter(|(_, shape)| !shape.exiting && !claimed.contains(&shape.key))
                        .min_by_key(|(_, shape)| shape.rows.start.abs_diff(target.rows.start))
                        .map(|(index, _)| index)
                });
            let mut shape = if let Some(index) = matched {
                let shape = &previous[index];
                claimed.insert(shape.key);
                SelectionShape {
                    key: shape.key,
                    rows: target.rows.clone(),
                    geometry: shape.geometry.clone(),
                    opacity: shape.opacity.clone(),
                    exiting: false,
                }
            } else {
                self.sequence += 1;
                let from = previous
                    .iter()
                    .max_by_key(|shape| overlap(shape))
                    .filter(|shape| overlap(shape) > 0)
                    .map_or(target.rect, |shape| shape.geometry.value(now));
                SelectionShape {
                    key: self.sequence,
                    rows: target.rows.clone(),
                    geometry: ValueTween {
                        from,
                        to: from,
                        changed_at: now,
                        motion: spring,
                    },
                    opacity: ValueTween {
                        from: [0.0],
                        to: [0.0],
                        changed_at: now,
                        motion: Motion::new(80, framer_ease_out),
                    },
                    exiting: false,
                }
            };
            shape.geometry.retarget(target.rect, spring, now);
            shape
                .opacity
                .retarget([opacity], Motion::new(80, framer_ease_out), now);
            self.shapes.push(shape);
        }
        for mut shape in previous
            .into_iter()
            .filter(|shape| !claimed.contains(&shape.key))
        {
            shape.exiting = true;
            shape
                .opacity
                .retarget([0.0], Motion::new(120, framer_ease_out), now);
            self.shapes.push(shape);
        }
    }
}

#[derive(IntoElement)]
pub struct SelectionLayers {
    pub id: ElementId,
    pub targets: Vec<SelectionTarget>,
    pub opacity: f32,
    pub color: Rgba,
}

impl RenderOnce for SelectionLayers {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let now = crate::shell::host::ShellHost::now(cx);
        let shapes = window.with_global_id(self.id, |id, window| {
            window.with_element_state(id, |state: Option<SelectionState>, window| {
                let mut state = state.unwrap_or_default();
                state.sync(&self.targets, self.opacity, now);
                let shapes = state
                    .shapes
                    .iter()
                    .map(|shape| {
                        if crate::motion::elapsed(now, shape.geometry.changed_at)
                            < shape.geometry.motion.duration
                            || crate::motion::elapsed(now, shape.opacity.changed_at)
                                < shape.opacity.motion.duration
                        {
                            window.request_animation_frame();
                        }
                        let [left, top, width, height] = shape.geometry.value(now);
                        div()
                            .absolute()
                            .left(px(left))
                            .top(px(top))
                            .w(px(width))
                            .h(px(height))
                            .rounded(px(6.0))
                            .bg(self.color)
                            .opacity(shape.opacity.value(now)[0])
                            .into_any_element()
                    })
                    .collect::<Vec<_>>();
                (shapes, state)
            })
        });
        div().absolute().inset_0().children(shapes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_merging_and_splitting_shapes_start_at_current_geometry() {
        use std::time::Duration;
        let now = Tick(1_000_000);
        let mut state = SelectionState::default();
        let target = |rows, top, height| SelectionTarget {
            rows,
            rect: [0.0, top, 200.0, height],
        };
        state.sync(
            &[target(0..1, 0.0, 44.0), target(2..3, 92.0, 44.0)],
            1.0,
            now,
        );
        state.sync(
            &[target(0..3, 0.0, 136.0)],
            1.0,
            now.saturating_add(Duration::from_millis(200)),
        );
        let first = state.shapes.iter().find(|shape| !shape.exiting).unwrap();
        assert_eq!(
            first
                .geometry
                .value(now.saturating_add(Duration::from_millis(200))),
            [0.0, 0.0, 200.0, 44.0]
        );
        let interrupted = now.saturating_add(Duration::from_millis(240));
        let sampled = first.geometry.value(interrupted);
        state.sync(&[target(1..2, 46.0, 44.0)], 0.8, interrupted);
        let moving = state.shapes.iter().find(|shape| !shape.exiting).unwrap();
        assert_eq!(moving.geometry.value(interrupted), sampled);
        state.sync(
            &[],
            1.0,
            interrupted.saturating_add(Duration::from_millis(1)),
        );
        assert!(state.shapes.iter().all(|shape| shape.exiting));
        state.sync(&[], 1.0, interrupted.saturating_add(Duration::from_secs(1)));
        assert!(state.shapes.is_empty());
    }

    #[test]
    fn a_single_selection_travels_between_disjoint_rows() {
        use std::time::Duration;
        let now = Tick(1_000_000);
        let mut state = SelectionState::default();
        state.sync(
            &[SelectionTarget {
                rows: 0..1,
                rect: [0.0, 0.0, 200.0, 44.0],
            }],
            1.0,
            now,
        );
        state.sync(
            &[SelectionTarget {
                rows: 3..4,
                rect: [0.0, 138.0, 200.0, 44.0],
            }],
            1.0,
            now.saturating_add(Duration::from_millis(200)),
        );
        assert_eq!(state.shapes.len(), 1);
        assert_eq!(
            state.shapes[0]
                .geometry
                .value(now.saturating_add(Duration::from_millis(200)))[1],
            0.0
        );
        assert_eq!(
            state.shapes[0]
                .geometry
                .value(now.saturating_add(Duration::from_millis(360)))[1],
            138.0
        );
    }

    #[test]
    fn selections_form_arbitrary_runs_including_other_and_multiple_splits() {
        assert_eq!(selected_ranges(&[]), Vec::<Range<usize>>::new());
        assert_eq!(
            selected_ranges(&[true, false, true, true, false, true]),
            vec![0..1, 2..4, 5..6]
        );
        assert_eq!(selected_ranges(&[true, true, true, true]), vec![0..4]);
        assert_eq!(
            selected_ranges(&[false, true, false, true]),
            vec![1..2, 3..4]
        );
    }
}
