//! Preview sizing and the pointer's menu-aim corridor, in window points.

use std::collections::VecDeque;

#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub x: f32,
    pub y: f32,
    pub at: u64,
}
#[derive(Clone, Copy, Debug)]
pub struct NearEdge {
    pub x: f32,
    pub top: f32,
    pub bottom: f32,
}

pub fn keeps(apex: Point, now: Point, edge: NearEdge) -> bool {
    let toward = (edge.x - apex.x).signum();
    if toward == 0.0 || (now.x - apex.x).signum() != toward || (edge.x - now.x).signum() != toward {
        return false;
    }
    let at = |corner| apex.y + (corner - apex.y) * (now.x - apex.x) / (edge.x - apex.x);
    now.y >= at(edge.top) - 0.5 && now.y <= at(edge.bottom) + 0.5
}

#[derive(Default)]
pub struct Aim {
    trail: VecDeque<Point>,
    pending: Option<String>,
    moved: u64,
}
impl Aim {
    pub fn point(
        &mut self,
        now: Point,
        row: Option<&str>,
        shown: Option<&str>,
        edge: Option<NearEdge>,
    ) -> Option<String> {
        self.trail
            .retain(|point| now.at.saturating_sub(point.at) <= 200);
        self.trail.push_back(now);
        self.moved = now.at;
        let Some(row) = row.filter(|row| Some(*row) != shown) else {
            self.pending = None;
            return None;
        };
        let apex = self
            .trail
            .iter()
            .rev()
            .find(|point| now.at.saturating_sub(point.at) >= 60)
            .or_else(|| self.trail.front())
            .copied();
        if apex
            .zip(edge)
            .is_some_and(|(apex, edge)| keeps(apex, now, edge))
        {
            self.pending = Some(row.into());
            None
        } else {
            self.pending = None;
            Some(row.into())
        }
    }
    /// A row waits for the pointer to rest before it previews.
    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }
    pub fn rest(&mut self, now: u64) -> Option<String> {
        if now.saturating_sub(self.moved) >= 100 {
            self.pending.take()
        } else {
            None
        }
    }
}

pub fn layout(frame: f32, has_rail: bool, beside_list: bool) -> (f32, Option<f32>) {
    let room = (frame - 65.5 - if beside_list { 351.0 } else { 0.0 } - 8.0).max(0.0);
    let detail = 340.0_f32.min(room);
    let rail_room = 150.0_f32.min(room - 340.0);
    let rail = (has_rail && rail_room >= 96.0).then_some(rail_room);
    (detail + rail.unwrap_or(0.0), rail)
}
pub fn top(row_top: f32, row_bottom: f32, height: f32, frame: f32) -> f32 {
    let floor = frame - 8.0;
    let max = 460.0_f32.min(frame - 16.0).max(0.0);
    let wanted = if row_top + max <= floor {
        row_top
    } else {
        row_bottom - height
    };
    wanted.min(floor - height).max(8.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn narrow_screen_shrinks_then_drops_rail_before_detail() {
        assert_eq!(layout(950.0, true, true), (490.0, Some(150.0)));
        assert_eq!(layout(870.0, true, true), (445.5, Some(105.5)));
        assert_eq!(layout(850.0, true, true), (340.0, None));
        assert!(layout(700.0, true, true).0 < 340.0);
    }
    #[test]
    fn previews_reach_their_rows_even_at_bottom_of_screen() {
        assert_eq!(top(100.0, 130.0, 300.0, 800.0), 100.0);
        assert_eq!(top(700.0, 730.0, 300.0, 800.0), 430.0);
    }
    #[test]
    fn diagonal_travel_keeps_preview_until_crossed_row_rests() {
        let mut aim = Aim::default();
        let edge = Some(NearEdge {
            x: 100.0,
            top: 0.0,
            bottom: 200.0,
        });
        aim.point(
            Point {
                x: 200.0,
                y: 50.0,
                at: 0,
            },
            Some("a"),
            Some("a"),
            edge,
        );
        assert!(aim
            .point(
                Point {
                    x: 160.0,
                    y: 70.0,
                    at: 70
                },
                Some("b"),
                Some("a"),
                edge
            )
            .is_none());
        assert!(aim.rest(169).is_none());
        assert_eq!(aim.rest(170), Some("b".into()));
    }
    #[test]
    fn away_from_card_changes_row_immediately_on_either_side() {
        for sign in [-1.0, 1.0] {
            assert!(!keeps(
                Point {
                    x: sign * 200.0,
                    y: 50.0,
                    at: 0
                },
                Point {
                    x: sign * 220.0,
                    y: 60.0,
                    at: 70
                },
                NearEdge {
                    x: sign * 100.0,
                    top: 0.0,
                    bottom: 200.0
                }
            ));
        }
    }

    #[test]
    fn entering_the_card_cancels_a_crossed_rows_pending_switch() {
        let mut aim = Aim::default();
        let edge = Some(NearEdge {
            x: 100.0,
            top: 0.0,
            bottom: 200.0,
        });
        aim.point(
            Point {
                x: 200.0,
                y: 50.0,
                at: 0,
            },
            Some("a"),
            Some("a"),
            edge,
        );
        aim.point(
            Point {
                x: 160.0,
                y: 70.0,
                at: 70,
            },
            Some("b"),
            Some("a"),
            edge,
        );
        aim.point(
            Point {
                x: 90.0,
                y: 80.0,
                at: 90,
            },
            None,
            Some("a"),
            edge,
        );
        assert_eq!(aim.rest(500), None);
    }
}
