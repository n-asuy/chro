//! Which global input samples reach the edge, and how soon the host
//! samples again.
//!
//! Global input without a privacy permission can only be polled: event
//! monitors for keys need accessibility trust. The host polls on its own
//! thread; this filter keeps that poll away from the edge's state machines.
//! A sample reaches the edge only when something the edge reads changed:
//! a modifier, the button, Escape, a key pressed while Option is down, or
//! the pointer on or leaving the edge (anywhere, during a press that began
//! on it). The poll slows down while nothing happens near the edge.

use std::time::Duration;

use super::model::Sample;

/// The sampling interval while the person is at the edge, holds a
/// modifier or the button, or input just changed.
pub const ENGAGED_INTERVAL: Duration = Duration::from_millis(8);

/// The sampling interval otherwise. A modifier press is held longer than
/// this, so the first sample of an Option tap still sees it down.
pub const RESTING_INTERVAL: Duration = Duration::from_millis(33);

/// How long sampling stays engaged after the last change it delivered.
pub const ENGAGED_FOR: Duration = Duration::from_millis(500);

/// The screen area the edge window covers, in the samples' coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Region {
    pub fn contains(&self, (x, y): (f32, f32)) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

/// What to do with one sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputStep {
    /// Hand the sample to the edge.
    pub deliver: bool,
    /// When to sample next.
    pub next: Duration,
}

#[derive(Default)]
pub struct InputFilter {
    /// The last sample handed to the edge.
    delivered: Option<Sample>,
    /// The button went down on the edge and is still down.
    pressed_on_edge: bool,
    /// Until when sampling stays engaged, as time since sampling began.
    engaged_until: Duration,
}

impl InputFilter {
    /// Filters `sample`, taken `now` after sampling began, with the edge
    /// window at `region` when the host knows where it is. Without a region
    /// every pointer move reaches the edge.
    pub fn step(&mut self, sample: Sample, region: Option<Region>, now: Duration) -> InputStep {
        let on_edge = |cursor| region.is_none_or(|region: Region| region.contains(cursor));
        let pressed = sample.button && !self.delivered.is_some_and(|last| last.button);
        if pressed {
            self.pressed_on_edge = on_edge(sample.cursor);
        } else if !sample.button {
            self.pressed_on_edge = false;
        }
        let deliver = match self.delivered {
            None => true,
            Some(last) => {
                let keys = last.keys.option != sample.keys.option
                    || last.keys.other_modifier != sample.keys.other_modifier
                    // A key pressed with Option makes the press unclean.
                    || (sample.keys.option && last.keys.key_downs != sample.keys.key_downs);
                let pointer = last.cursor != sample.cursor
                    && (on_edge(sample.cursor)
                        || on_edge(last.cursor)
                        || (sample.button && self.pressed_on_edge));
                keys || pointer || last.button != sample.button || last.escape != sample.escape
            }
        };
        if deliver {
            self.delivered = Some(sample);
            self.engaged_until = now + ENGAGED_FOR;
        }
        let near = region.is_some_and(|region| region.contains(sample.cursor));
        let engaged = near
            || sample.button
            || sample.keys.option
            || sample.keys.other_modifier
            || now < self.engaged_until;
        InputStep {
            deliver,
            next: if engaged {
                ENGAGED_INTERVAL
            } else {
                RESTING_INTERVAL
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edge::option_tap::KeyState;

    const EDGE: Region = Region {
        x: 0.0,
        y: 0.0,
        width: 100.0,
        height: 1000.0,
    };

    fn at(x: f32, y: f32) -> Sample {
        Sample {
            cursor: (x, y),
            keys: KeyState {
                option: false,
                other_modifier: false,
                key_downs: 0,
            },
            button: false,
            escape: false,
        }
    }

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn pointer_moves_away_from_the_edge_stay_with_the_host() {
        let mut filter = InputFilter::default();
        assert!(filter.step(at(500.0, 10.0), Some(EDGE), ms(0)).deliver);
        let step = filter.step(at(600.0, 20.0), Some(EDGE), ms(600));
        assert_eq!(
            step,
            InputStep {
                deliver: false,
                next: RESTING_INTERVAL
            }
        );
        // Typing elsewhere is not the edge's business either.
        let mut typed = at(600.0, 20.0);
        typed.keys.key_downs = 3;
        assert!(!filter.step(typed, Some(EDGE), ms(700)).deliver);
    }

    #[test]
    fn the_pointer_on_the_edge_and_its_way_out_reach_the_edge() {
        let mut filter = InputFilter::default();
        filter.step(at(500.0, 10.0), Some(EDGE), ms(0));
        let enter = filter.step(at(50.0, 10.0), Some(EDGE), ms(1000));
        assert_eq!(
            enter,
            InputStep {
                deliver: true,
                next: ENGAGED_INTERVAL
            }
        );
        assert!(filter.step(at(60.0, 12.0), Some(EDGE), ms(1008)).deliver);
        assert!(filter.step(at(300.0, 12.0), Some(EDGE), ms(1016)).deliver);
        assert!(!filter.step(at(310.0, 12.0), Some(EDGE), ms(1024)).deliver);
    }

    #[test]
    fn a_press_that_began_on_the_edge_is_followed_anywhere() {
        let mut filter = InputFilter::default();
        filter.step(at(50.0, 10.0), Some(EDGE), ms(0));
        let mut down = at(50.0, 10.0);
        down.button = true;
        assert!(filter.step(down, Some(EDGE), ms(8)).deliver);
        let mut dragged = at(400.0, 300.0);
        dragged.button = true;
        assert!(filter.step(dragged, Some(EDGE), ms(16)).deliver);
        dragged.cursor = (420.0, 310.0);
        assert!(filter.step(dragged, Some(EDGE), ms(24)).deliver);

        // A press elsewhere reaches the edge (it folds an open panel), but
        // its drag does not.
        let mut filter = InputFilter::default();
        filter.step(at(500.0, 10.0), Some(EDGE), ms(0));
        let mut down = at(500.0, 10.0);
        down.button = true;
        assert!(filter.step(down, Some(EDGE), ms(8)).deliver);
        down.cursor = (520.0, 30.0);
        assert!(!filter.step(down, Some(EDGE), ms(16)).deliver);
    }

    #[test]
    fn option_and_keys_pressed_with_it_reach_the_edge_and_engage_sampling() {
        let mut filter = InputFilter::default();
        filter.step(at(500.0, 10.0), Some(EDGE), ms(0));
        let mut option = at(500.0, 10.0);
        option.keys.option = true;
        assert_eq!(
            filter.step(option, Some(EDGE), ms(1000)),
            InputStep {
                deliver: true,
                next: ENGAGED_INTERVAL
            }
        );
        // Held without change: nothing new, but sampling stays fast so the
        // release is timed precisely.
        assert_eq!(
            filter.step(option, Some(EDGE), ms(2000)),
            InputStep {
                deliver: false,
                next: ENGAGED_INTERVAL
            }
        );
        option.keys.key_downs = 1;
        assert!(filter.step(option, Some(EDGE), ms(2008)).deliver);
        option.keys.option = false;
        assert!(filter.step(option, Some(EDGE), ms(2016)).deliver);
        assert_eq!(
            filter.step(option, Some(EDGE), ms(2016) + ENGAGED_FOR).next,
            RESTING_INTERVAL
        );
    }

    #[test]
    fn without_a_known_region_every_move_reaches_the_edge() {
        let mut filter = InputFilter::default();
        filter.step(at(500.0, 10.0), None, ms(0));
        assert!(filter.step(at(900.0, 10.0), None, ms(8)).deliver);
        assert!(!filter.step(at(900.0, 10.0), None, ms(16)).deliver);
    }
}
