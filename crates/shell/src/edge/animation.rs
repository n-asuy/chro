//! CSS timelines shared by the ordinary edge UI and the controllable clock.
//! Property transitions retain their current value on interruption and apply
//! CSS's reversing shortening factor. Keyframes restart on mount/name changes.
use std::collections::BTreeMap;
pub const NOTICE_EXIT_MS: f64 = 70.0;
pub const FLASH_MS: u64 = 1400;
/// `.edge-arow[data-flash]` overrides the row duration in the original CSS.
pub const FLASH_ROW_ENTER_MS: f64 = 120.0;

pub const FADE_IN: &[(f64, f64)] = &[(0.0, 0.0), (1.0, 1.0)];
pub const TAKE_X: &[(f64, f64)] = &[(0.0, 1.0), (0.4, 1.6), (1.0, 1.0)];
pub const TAKE_Y: &[(f64, f64)] = &[(0.0, 1.0), (0.4, 1.08), (1.0, 1.0)];
pub const HALO_OPACITY: &[(f64, f64)] = &[(0.0, 0.0), (0.3, 1.0), (1.0, 0.0)];
pub const SLOT_HALO_SCALE: &[(f64, f64)] = &[(0.0, 1.0), (0.3, 1.0), (1.0, 1.25)];
pub const ROW_HALO_SCALE: &[(f64, f64)] = &[(0.0, 0.6), (0.3, 1.0), (1.0, 1.25)];

pub const TIMINGS: &[(&str, u64)] = &[
    ("take", 520),
    ("ui-color", 150),
    ("chrome-move", 420),
    ("chrome-fade", 220),
    ("chrome-morph", 300),
    ("chrome-height", 160),
    ("capsule-delay", 30),
    ("inbox-delay", 60),
    ("more-delay", 90),
    ("toggle-move", 180),
    ("bar-step", 50),
    ("talk-open-fade", 90),
    ("talk-open-grow", 380),
    ("talk-open-delay", 60),
    ("talk-close-fade", 120),
    ("talk-close-shrink", 260),
    ("word-in", 360),
    ("receipt-in", 220),
    ("live-pulse", 1200),
    ("ask-fade", 60),
    ("ask-leave", 100),
    ("more-dots-fade", 90),
    ("more-items-fade", 120),
    ("more-items-delay", 30),
    ("flare-fade", 200),
    ("dot-scale", 320),
    ("dot-tint", 240),
    ("spinner-fade", 160),
    ("spinner-shrink", 200),
    ("spin", 900),
    ("spin-stagger", 170),
    ("breathe", 1300),
    ("dot-grow", 320),
    ("panel-fade", 110),
    ("panel-move", 320),
    ("panel-quick-fade", 60),
    ("panel-quick-move", 160),
    ("hint-fade", 90),
    ("notice-fade", 220),
    ("notice-move", 520),
    ("flash-halo", 900),
    ("row-fade", 380),
    ("row-hover", 80),
    ("ring-breathe", 1800),
    ("ring-orbit", 1600),
];

pub fn ms(name: &str) -> f64 {
    TIMINGS
        .iter()
        .find(|(key, _)| *key == name)
        .unwrap_or_else(|| panic!("unknown edge CSS timing: {name}"))
        .1 as f64
}

pub use crate::motion::CssEasing as Curve;

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub duration: f64,
    pub delay: f64,
    pub curve: Curve,
}

impl Timing {
    pub fn new(name: &str, curve: Curve) -> Self {
        Self {
            duration: ms(name),
            delay: 0.0,
            curve,
        }
    }
    pub fn delay(mut self, name: &str) -> Self {
        self.delay = ms(name);
        self
    }
}

/// Expanded chrome selectors outrank the hidden-presence delay rule in CSS.
/// Visibility changes the target value, while the surface controls the delay.
pub fn chrome_timing(part: &str, expanded: bool, duration: &str, curve: Curve) -> Timing {
    let timing = Timing::new(duration, curve);
    if expanded && part != "tools" {
        timing.delay(match part {
            "inbox" => "inbox-delay",
            "capsule" => "capsule-delay",
            _ => "more-delay",
        })
    } else {
        timing
    }
}

/// Sample every chrome target before painting any of its overlapping pieces.
#[derive(Debug, PartialEq)]
pub struct ChromePose {
    pub opacity: f32,
    pub offset: f64,
    pub scale: f64,
}

pub fn chrome_pose(
    store: &mut Store,
    part: &str,
    expanded: bool,
    hidden: bool,
    left: bool,
) -> ChromePose {
    let visible_when_collapsed = part == "capsule";
    let on = (expanded || visible_when_collapsed) && !hidden;
    let timing = |duration, curve| chrome_timing(part, expanded, duration, curve);
    let opacity = store.transition(
        &format!("finite/chrome/{part}/opacity"),
        if on { 1.0 } else { 0.0 },
        if on { 1.0 } else { 0.0 },
        timing("chrome-fade", Curve::EdgeOut),
    );
    let offset = if hidden {
        40.0
    } else if expanded || visible_when_collapsed {
        0.0
    } else {
        14.0
    } * if left { -1.0 } else { 1.0 };
    let offset = store.transition_precise(
        &format!("finite/chrome/{part}/translate"),
        offset,
        offset,
        timing("chrome-move", Curve::Spring),
    );
    let scale = if hidden || expanded || visible_when_collapsed {
        1.0
    } else {
        0.8
    };
    let scale = store.transition_precise(
        &format!("finite/chrome/{part}/scale"),
        scale,
        scale,
        timing("chrome-move", Curve::Spring),
    );
    ChromePose {
        opacity,
        offset,
        scale,
    }
}

pub fn begin_chrome_frame(store: &mut Store, expanded: bool, hidden: bool, left: bool) {
    for part in ["capsule", "inbox", "tools", "more"] {
        chrome_pose(store, part, expanded, hidden, left);
    }
}

/// Active accelerated siblings promote the overlapping capsule too. Keep each
/// local source through identity poses, then return to ordinary root painting.
pub fn compositor_transition_active(store: &Store, scope: &str) -> bool {
    ["opacity", "translate", "scale"]
        .iter()
        .any(|property| store.transition_active(&format!("finite/{scope}/{property}")))
}

fn chrome_own_compositor_active(store: &Store, part: &str) -> bool {
    compositor_transition_active(store, &format!("chrome/{part}"))
}

pub fn chrome_compositor_active(store: &Store, part: &str) -> bool {
    chrome_own_compositor_active(store, part)
        || (part == "capsule"
            && ["inbox", "tools", "more"]
                .iter()
                .any(|part| chrome_own_compositor_active(store, part)))
}

/// Overlap promotion preserves the containing display-item paint grid.
/// An owned transform/opacity transition uses a local record, including at
/// identity endpoints; the original LayerTree reasons distinguish these.
pub fn chrome_uses_parent_paint_grid(store: &Store, part: &str) -> bool {
    part == "capsule"
        && !chrome_own_compositor_active(store, part)
        && chrome_compositor_active(store, part)
}

#[derive(Clone, Debug)]
struct Transition {
    from: f64,
    to: f64,
    at: f64,
    timing: Timing,
    reverse_from: f64,
    shortening: f64,
    seen: u64,
    last_age: f64,
    last_value: f64,
    animated_value: Option<f64>,
}

// Blink's AnimationTimeDelta stores seconds. Convert each operand before
// subtraction/division to preserve its observable WAAPI iteration progress.
fn active_progress(age_ms: f64, delay_ms: f64, duration_ms: f64) -> f64 {
    (age_ms / 1000.0 - delay_ms / 1000.0) / (duration_ms / 1000.0)
}

impl Transition {
    fn progress(&self, age: f64) -> f64 {
        if age < self.timing.delay {
            0.0
        } else if self.timing.duration == 0.0 {
            1.0
        } else {
            active_progress(age, self.timing.delay, self.timing.duration).clamp(0.0, 1.0)
        }
    }
    fn value(&self, age: f64) -> f64 {
        self.from + (self.to - self.from) * self.timing.curve.sample(self.progress(age))
    }
}

#[derive(Clone, Debug)]
struct Mount {
    version: String,
    at: f64,
    seen: u64,
}

pub use crate::motion::frame::FrameDemand;

#[derive(Default)]
pub struct Store {
    now: f64,
    frame: u64,
    transitions: BTreeMap<String, Transition>,
    mounts: BTreeMap<String, Mount>,
    /// A paused clock is supplied by tests, without changing any renderer.
    pub paused: bool,
    pub elapsed_overrides: BTreeMap<String, f64>,
    /// A finite transition or keyframe moved this frame.
    transitioning: bool,
    /// An on-screen infinite animation was sampled this frame.
    cycling: bool,
    samples: BTreeMap<String, serde_json::Value>,
}

fn overridden(overrides: &BTreeMap<String, f64>, key: &str, fallback: f64) -> f64 {
    overrides
        .iter()
        .filter(|(prefix, _)| {
            key == prefix.as_str() || (prefix.ends_with('/') && key.starts_with(prefix.as_str()))
        })
        .max_by_key(|(prefix, _)| prefix.len())
        .map(|(_, value)| *value)
        .unwrap_or(fallback)
}

impl Store {
    #[cfg(test)]
    pub fn begin_frame(&mut self, now: u64) {
        self.begin_frame_at(now as f64);
    }
    pub fn begin_frame_at(&mut self, now: f64) {
        self.now = now;
        self.frame += 1;
        self.transitioning = false;
        self.cycling = false;
        self.samples.clear();
    }
    /// The clock time of the current frame, in milliseconds.
    pub fn now(&self) -> f64 {
        self.now
    }
    pub fn end_frame(&mut self) {
        self.transitions.retain(|_, track| track.seen == self.frame);
        self.mounts.retain(|_, mount| mount.seen == self.frame);
    }
    pub fn frame_demand(&self) -> FrameDemand {
        if self.paused {
            FrameDemand::Idle
        } else if self.transitioning {
            FrameDemand::Continuous
        } else if self.cycling {
            FrameDemand::Ambient
        } else {
            FrameDemand::Idle
        }
    }
    pub fn elapsed(&self, key: &str, fallback: f64) -> f64 {
        overridden(&self.elapsed_overrides, key, fallback)
    }
    pub fn age(&mut self, key: &str, version: &str) -> f64 {
        let mount = self.mounts.entry(key.into()).or_insert_with(|| Mount {
            version: version.into(),
            at: self.now,
            seen: self.frame,
        });
        if mount.version != version {
            mount.version = version.into();
            mount.at = self.now;
        }
        mount.seen = self.frame;
        overridden(&self.elapsed_overrides, key, self.now - mount.at)
    }
    pub fn cycle(&mut self, key: &str, version: &str, duration: &str) -> f64 {
        self.cycle_with_delay(key, version, duration, 0.0)
    }
    pub fn cycle_with_delay(
        &mut self,
        key: &str,
        version: &str,
        duration: &str,
        delay: f64,
    ) -> f64 {
        self.cycling = true;
        self.offscreen_cycle_with_delay(key, version, duration, delay)
    }
    /// Advances an infinite animation whose element paints nothing (for
    /// example a spinner at zero opacity). Its phase stays continuous with
    /// [`Self::cycle_with_delay`], but it does not keep the window painting.
    pub fn offscreen_cycle_with_delay(
        &mut self,
        key: &str,
        version: &str,
        duration: &str,
        delay: f64,
    ) -> f64 {
        let age = self.age(key, version);
        let period = ms(duration);
        let phase = active_progress(age, delay, period).rem_euclid(1.0);
        self.samples.insert(
            key.into(),
            serde_json::json!({"kind":"cycle", "version":version,
            "age_ms":age, "duration_ms":period,"delay_ms":delay,"curve":"Linear","iterations":"infinite", "phase":phase}),
        );
        phase
    }
    pub fn keyframe(
        &mut self,
        key: &str,
        version: &str,
        duration: &str,
        curve: Curve,
        frames: &[(f64, f64)],
    ) -> f64 {
        self.keyframe_with_base(
            key,
            version,
            duration,
            curve,
            frames,
            frames.last().expect("keyframes").1,
        )
    }
    pub fn keyframe_both(
        &mut self,
        key: &str,
        version: &str,
        duration: &str,
        curve: Curve,
        frames: &[(f64, f64)],
    ) -> f64 {
        let age = self.age(key, version);
        let value = self.keyframe_with_base(
            key,
            version,
            duration,
            curve,
            frames,
            if age < 0.0 {
                frames[0].1
            } else {
                frames.last().expect("keyframes").1
            },
        );
        self.samples.get_mut(key).expect("keyframe sample")["fill"] = "both".into();
        value
    }
    pub fn keyframe_with_base(
        &mut self,
        key: &str,
        version: &str,
        duration: &str,
        curve: Curve,
        frames: &[(f64, f64)],
        underlying: f64,
    ) -> f64 {
        let age = self.age(key, version);
        let duration = ms(duration);
        let active = age >= 0.0 && age < duration;
        self.transitioning |= active;
        let value = if active {
            sample_keyframes(active_progress(age, 0.0, duration), curve, frames)
        } else {
            underlying
        };
        self.samples.insert(key.into(), serde_json::json!({"kind":"keyframes", "version":version,
            "age_ms":age,"duration_ms":duration,"curve":format!("{curve:?}"),"iterations":1,"fill":"none","active":active,
            "frames":frames,"underlying":underlying,"value":value}));
        value
    }
    pub fn mounted_age(&self, key: &str) -> Option<f64> {
        self.mounts
            .get(key)
            .map(|mount| overridden(&self.elapsed_overrides, key, self.now - mount.at))
    }
    pub fn transition_active(&self, key: &str) -> bool {
        self.transitions.get(key).is_some_and(|track| {
            let age = overridden(&self.elapsed_overrides, key, self.now - track.at);
            track.from != track.to && age >= 0.0 && age < track.timing.delay + track.timing.duration
        })
    }
    pub fn animated_value(&mut self, key: &str, value: f64) {
        if let Some(track) = self.transitions.get_mut(key) {
            track.animated_value = Some(value);
        }
    }
    pub fn transition(&mut self, key: &str, target: f64, initial: f64, timing: Timing) -> f32 {
        self.transition_precise(key, target, initial, timing) as f32
    }
    /// Preserve CSS interpolation precision until a transform is composed.
    pub fn transition_precise(
        &mut self,
        key: &str,
        target: f64,
        initial: f64,
        timing: Timing,
    ) -> f64 {
        let track = self
            .transitions
            .entry(key.into())
            .or_insert_with(|| Transition {
                from: initial,
                to: target,
                at: self.now,
                timing,
                reverse_from: initial,
                shortening: 1.0,
                seen: self.frame,
                last_age: 0.0,
                last_value: initial,
                animated_value: None,
            });
        let age = overridden(&self.elapsed_overrides, key, self.now - track.at);
        if track.to != target {
            // A paused Web Animation keeps its old computed pose while a
            // replacement transition is created; seeking the replacement must
            // not retroactively seek the old track to its own time zero.
            let old_age = if self.paused { track.last_age } else { age };
            let current = track.animated_value.unwrap_or_else(|| {
                if self.paused {
                    track.last_value
                } else {
                    track.value(old_age)
                }
            });
            let factor = if target == track.reverse_from && track.animated_value.is_none() {
                (track.timing.curve.sample(track.progress(old_age)) * track.shortening + 1.0
                    - track.shortening)
                    .abs()
                    .clamp(0.0, 1.0)
            } else {
                1.0
            };
            let reverse_from = track.to;
            *track = Transition {
                from: current,
                to: target,
                at: self.now,
                timing: Timing {
                    duration: timing.duration * factor,
                    delay: if timing.delay < 0.0 {
                        timing.delay * factor
                    } else {
                        timing.delay
                    },
                    curve: timing.curve,
                },
                reverse_from,
                shortening: factor,
                seen: self.frame,
                last_age: 0.0,
                last_value: current,
                animated_value: None,
            };
        }
        track.animated_value = None;
        track.seen = self.frame;
        let age = overridden(&self.elapsed_overrides, key, self.now - track.at);
        self.transitioning |=
            track.from != track.to && age < track.timing.delay + track.timing.duration;
        let value = track.value(age);
        track.last_age = age;
        track.last_value = value;
        value
    }
    #[cfg(any(test, feature = "edge-parity"))]
    pub fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({"paused":self.paused,"samples":self.samples,"transitions":self.transitions.iter().map(|(key,track)|(key,serde_json::json!({"from":track.from,"to":track.to,"age_ms":overridden(&self.elapsed_overrides,key,self.now-track.at),"duration_ms":track.timing.duration,"delay_ms":track.timing.delay,"curve":format!("{:?}",track.timing.curve),"linear_progress":track.progress(overridden(&self.elapsed_overrides,key,self.now-track.at)),"eased_progress":track.timing.curve.sample(track.progress(overridden(&self.elapsed_overrides,key,self.now-track.at))),"value":track.value(overridden(&self.elapsed_overrides,key,self.now-track.at))}))).collect::<BTreeMap<_,_>>()})
    }
}

/// WAAPI dot growth has no fill: after 320 ms the CSS slot height wins.
/// Replacements at an existing index are deliberately not arrivals.
#[derive(Default)]
pub struct SlotGrowth {
    before: Option<Vec<String>>,
    active: BTreeMap<String, (u64, f32)>,
}
impl SlotGrowth {
    pub fn heights(
        &mut self,
        ids: &[String],
        expanded: bool,
        now: u64,
        store: &mut Store,
    ) -> Vec<f32> {
        if let Some(before) = &self.before {
            for (index, id) in ids.iter().enumerate() {
                if index >= before.len() && !before.contains(id) {
                    self.active
                        .insert(id.clone(), (now, if expanded { 32.0 } else { 15.0 }));
                }
            }
        }
        self.before = Some(ids.to_vec());
        self.active.retain(|id, _| ids.contains(id));
        ids.iter()
            .map(|id| {
                let height = if expanded { 34.0 } else { 15.0 };
                let Some((at, pitch)) = self.active.get(id) else {
                    return height;
                };
                let key = format!("finite/grow/{id}/height");
                let age = store.age(&key, &at.to_string());
                if age >= ms("dot-grow") {
                    return height;
                }
                store.keyframe(
                    &key,
                    &at.to_string(),
                    "dot-grow",
                    Curve::EdgeOut,
                    &[(0.0, 0.0), (1.0, *pitch as f64)],
                ) as f32
            })
            .collect()
    }
    pub fn opacity(&self, id: &str, store: &mut Store) -> f32 {
        let Some((at, _)) = self.active.get(id) else {
            return 1.0;
        };
        store.keyframe(
            &format!("finite/grow/{id}/opacity"),
            &at.to_string(),
            "dot-grow",
            Curve::EdgeOut,
            &[(0.0, 0.0), (1.0, 1.0)],
        ) as f32
    }
}

/// CSS interpolates alpha and premultiplied sRGB components for colors.
pub fn color(store: &mut Store, key: &str, target: gpui::Rgba, timing: Timing) -> gpui::Rgba {
    let alpha = store.transition(
        &format!("{key}/alpha"),
        target.a as f64,
        target.a as f64,
        timing,
    );
    let channels = [target.r, target.g, target.b].map(|channel| channel * target.a);
    let mut result = [0.0; 3];
    for (index, value) in channels.into_iter().enumerate() {
        result[index] = store.transition(
            &format!("{key}/{index}"),
            value as f64,
            value as f64,
            timing,
        );
    }
    if alpha > 0.0 {
        for channel in &mut result {
            *channel /= alpha;
        }
    }
    gpui::Rgba {
        r: result[0],
        g: result[1],
        b: result[2],
        a: alpha,
    }
}

pub fn sample_keyframes(progress: f64, curve: Curve, frames: &[(f64, f64)]) -> f64 {
    for pair in frames.windows(2) {
        let [(a, from), (b, to)] = [pair[0], pair[1]];
        if progress <= b {
            return from + (to - from) * curve.sample((progress - a) / (b - a));
        }
    }
    frames.last().expect("keyframes").1
}

pub fn breathe(phase: f64, minimum: f64) -> f32 {
    sample_keyframes(
        phase,
        Curve::EaseInOut,
        &[(0.0, 1.0), (0.5, minimum), (1.0, 1.0)],
    ) as f32
}

#[cfg(test)]
mod tests {
    #[test]
    fn cycle_progress_matches_the_measured_blink_seconds_arithmetic() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/testdata/20261124-edge-pixel-parity/reference-cycle-progress.json"
        )))
        .unwrap();
        for sample in fixture["samples"].as_array().unwrap() {
            let phase = active_progress(
                sample["age_ms"].as_f64().unwrap(),
                sample["delay_ms"].as_f64().unwrap(),
                sample["duration_ms"].as_f64().unwrap(),
            )
            .rem_euclid(1.0);
            assert_eq!(
                phase,
                sample["reference_progress"].as_f64().unwrap(),
                "{sample}"
            );
        }
    }
    use super::*;
    #[test]
    fn chrome_presence_keeps_the_expanded_selector_delay() {
        for (part, expanded_delay) in [
            ("tools", 0.0),
            ("capsule", 30.0),
            ("inbox", 60.0),
            ("more", 90.0),
        ] {
            for (duration, curve) in [
                ("chrome-fade", Curve::EdgeOut),
                ("chrome-move", Curve::Spring),
            ] {
                assert_eq!(
                    chrome_timing(part, true, duration, curve).delay,
                    expanded_delay
                );
                assert_eq!(chrome_timing(part, false, duration, curve).delay, 0.0);
            }
        }
    }
    #[test]
    fn more_opacity_promotion_matches_the_original_layer_lifetime() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-more-layer-lifetime.json"
        ))
        .unwrap();
        for row in reference["rows"].as_array().unwrap() {
            let fraction = row["percent"].as_f64().unwrap() / 100.;
            for (class, key, target, timing) in [
                (
                    "edge-more-items",
                    "finite/more/items",
                    1.,
                    Timing::new("more-items-fade", Curve::Ease).delay("more-items-delay"),
                ),
                (
                    "edge-more-dots",
                    "finite/more/dots",
                    0.,
                    Timing::new("more-dots-fade", Curve::Ease),
                ),
            ] {
                let mut store = Store::default();
                store.begin_frame(0);
                store
                    .elapsed_overrides
                    .insert(key.into(), fraction * (timing.duration + timing.delay));
                store.transition(key, target, 1. - target, timing);
                let promoted = row["parts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|part| part["class_name"] == class);
                assert_eq!(
                    store.transition_active(key),
                    promoted,
                    "{class} at {fraction}"
                );
            }
        }
    }

    #[test]
    fn notice_exit_retains_its_layer_at_identity_until_the_css_endpoint() {
        let mut store = Store::default();
        let key = "finite/notice/question/scale";
        let enter = Timing::new("notice-move", Curve::Spring);
        store.begin_frame(0);
        store.transition_precise(key, 1.0, 0.6, enter);
        store.begin_frame(1000);
        assert_eq!(store.transition_precise(key, 1.0, 0.6, enter), 1.0);
        assert!(!store.transition_active(key));

        let exit = Timing {
            duration: NOTICE_EXIT_MS,
            delay: 0.0,
            curve: Curve::Linear,
        };
        store.begin_frame(1001);
        assert_eq!(store.transition_precise(key, 0.6, 0.6, exit), 1.0);
        assert!(store.transition_active(key));
        store.begin_frame(1070);
        store.transition_precise(key, 0.6, 0.6, exit);
        assert!(store.transition_active(key));
        store.begin_frame(1071);
        assert_eq!(store.transition_precise(key, 0.6, 0.6, exit), 0.6);
        assert!(!store.transition_active(key));
    }

    #[test]
    fn accelerated_chrome_lifetimes_match_the_original_layer_tree() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-chrome-layer-lifetime.json"
        ))
        .unwrap();
        for sample in reference["samples"].as_array().unwrap() {
            let mut store = Store::default();
            store.begin_frame(0);
            for key in sample["active_transition_keys"].as_array().unwrap() {
                store.transition_precise(
                    key.as_str().unwrap(),
                    1.0,
                    0.0,
                    Timing::new("chrome-move", Curve::Spring),
                );
            }
            for part in ["capsule", "inbox", "tools", "more"] {
                let promoted = sample["promoted_chrome_parts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|value| value.as_str() == Some(part));
                assert_eq!(
                    chrome_compositor_active(&store, part),
                    promoted,
                    "{sample} {part}"
                );
                let parent_grid = sample["parent_grid_chrome_parts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|value| value.as_str() == Some(part));
                assert_eq!(chrome_uses_parent_paint_grid(&store, part), parent_grid);
            }
        }
    }

    #[test]
    fn chrome_sibling_layers_are_known_on_the_first_changed_frame() {
        for expanded in [false, true] {
            let mut store = Store::default();
            store.begin_frame(0);
            begin_chrome_frame(&mut store, !expanded, false, false);
            store.begin_frame(1000);
            begin_chrome_frame(&mut store, !expanded, false, false);
            store.begin_frame(1001);
            begin_chrome_frame(&mut store, expanded, false, false);
            assert!(chrome_compositor_active(&store, "capsule"));
            let tracks = store.snapshot()["transitions"].clone();
            let first = chrome_pose(&mut store, "capsule", expanded, false, false);
            let again = chrome_pose(&mut store, "capsule", expanded, false, false);
            assert_eq!(first, again);
            assert_eq!(store.snapshot()["transitions"], tracks);
        }
    }

    #[test]
    fn authored_css_timing_values_cannot_drift() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-values.json"
        ))
        .unwrap();
        for (name, value) in TIMINGS {
            if name.starts_with("ring-") {
                continue;
            }
            let key = format!("--edge-{name}");
            let css = if *name == "ui-color" {
                reference["inherited_timings"]["ui-color"].as_str().unwrap()
            } else {
                reference["variables"][key].as_str().unwrap()
            };
            let duration = if let Some(ms) = css.strip_suffix("ms") {
                ms.parse::<f64>().unwrap()
            } else {
                css.strip_suffix('s').unwrap().parse::<f64>().unwrap() * 1000.0
            };
            assert_eq!(*value as f64, duration, "{name}");
        }
    }
    #[test]
    fn compiled_keyframes_equal_the_measured_original_effects() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/motion-contract.json"
        ))
        .unwrap();
        for (name, frames) in [
            ("fade-in", FADE_IN),
            ("receipt-in", FADE_IN),
            ("take-x", TAKE_X),
            ("take-y", TAKE_Y),
            ("halo-opacity", HALO_OPACITY),
            ("slot-halo-scale", SLOT_HALO_SCALE),
            ("row-halo-scale", ROW_HALO_SCALE),
        ] {
            let measured: Vec<(f64, f64)> =
                serde_json::from_value(reference["tables"][name].clone()).unwrap();
            assert_eq!(frames, measured, "{name}");
        }
    }
    #[test]
    fn word_animation_retains_both_fills_without_changing_receipt_fill() {
        let mut store = Store {
            paused: true,
            ..Default::default()
        };
        for (age, expected) in [(-10.0, 0.0), (0.0, 0.0), (360.0, 1.0)] {
            store.elapsed_overrides.insert("word".into(), age);
            store.begin_frame(0);
            assert_eq!(
                store.keyframe_both("word", "mounted", "word-in", Curve::EdgeOut, FADE_IN),
                expected
            );
            assert_eq!(store.snapshot()["samples"]["word"]["fill"], "both");
            store.end_frame();
        }
    }
    #[test]
    fn reverse_uses_the_current_value_and_shortens_the_reverse_duration() {
        let mut store = Store::default();
        let timing = Timing::new("chrome-morph", Curve::Linear);
        store.begin_frame(0);
        assert_eq!(store.transition("width", 1.0, 0.0, timing), 0.0);
        store.begin_frame(75);
        assert_eq!(store.transition("width", 1.0, 0.0, timing), 0.25);
        assert_eq!(store.transition("width", 0.0, 0.0, timing), 0.25);
        store.begin_frame(150);
        assert_eq!(store.transition("width", 0.0, 0.0, timing), 0.0);
    }
    #[test]
    fn delays_and_mount_names_match_css_restart_rules() {
        let mut store = Store::default();
        let timing = Timing::new("talk-open-grow", Curve::Linear).delay("talk-open-delay");
        store.begin_frame(0);
        assert_eq!(store.transition("talk", 312.0, 48.0, timing), 48.0);
        store.begin_frame(60);
        assert_eq!(store.transition("talk", 312.0, 48.0, timing), 48.0);
        store.begin_frame(250);
        assert_eq!(store.transition("talk", 312.0, 48.0, timing), 180.0);
        assert_eq!(store.age("ring", "waiting"), 0.0);
        store.end_frame();
        store.begin_frame(500);
        assert_eq!(store.age("ring", "waiting"), 250.0);
        assert_eq!(store.age("ring", "running"), 0.0);
        store.end_frame();
        store.begin_frame(600);
        store.end_frame();
        store.begin_frame(700);
        assert_eq!(store.age("ring", "running"), 0.0);
    }
    #[test]
    fn spring_is_segment_eased_and_reaches_each_authored_keyframe() {
        let frames = [(0.0, 1.0), (0.4, 1.6), (1.0, 1.0)];
        assert_eq!(sample_keyframes(0.0, Curve::Spring, &frames), 1.0);
        assert_eq!(sample_keyframes(0.4, Curve::Spring, &frames), 1.6);
        assert_eq!(sample_keyframes(1.0, Curve::Spring, &frames), 1.0);
        assert!(sample_keyframes(0.4 * 0.231, Curve::Spring, &frames) > 1.6);
    }
}

#[cfg(test)]
mod growth_tests {
    use super::*;
    #[test]
    fn only_appended_dots_grow_and_waapi_has_no_forwards_fill() {
        let mut store = Store::default();
        let mut growth = SlotGrowth::default();
        store.begin_frame(0);
        assert_eq!(growth.heights(&["a".into()], true, 0, &mut store), [34.0]);
        store.end_frame();
        store.begin_frame(1);
        assert_eq!(growth.heights(&["b".into()], true, 1, &mut store), [34.0]);
        store.end_frame();
        store.begin_frame(2);
        assert_eq!(
            growth.heights(&["b".into(), "c".into()], true, 2, &mut store),
            [34.0, 0.0]
        );
        store.end_frame();
        store.begin_frame(322);
        assert_eq!(
            growth.heights(&["b".into(), "c".into()], true, 322, &mut store),
            [34.0, 34.0]
        );
    }
}

#[cfg(test)]
mod paused_replacement_tests {
    use super::*;
    #[test]
    fn negative_css_cycle_delay_is_applied_and_exposed_once() {
        let mut store = Store::default();
        store.elapsed_overrides.insert("cycle/test".into(), 55.0);
        store.begin_frame_at(0.0);
        assert_eq!(
            store.cycle_with_delay("cycle/test", "mounted", "spin", -170.0),
            0.25
        );
        let sample = &store.samples["cycle/test"];
        assert_eq!(sample["age_ms"], 55.0);
        assert_eq!(sample["delay_ms"], -170.0);
        assert_eq!(sample["phase"], 0.25);
    }
    #[test]
    fn replacement_reads_the_old_paused_pose_before_seeking_the_new_track() {
        let mut store = Store {
            paused: true,
            ..Default::default()
        };
        let timing = Timing::new("dot-tint", Curve::Linear);
        store.elapsed_overrides.insert("property".into(), 240.0);
        store.begin_frame(0);
        assert_eq!(store.transition("property", 10.0, 0.0, timing), 10.0);
        store.end_frame();
        store.elapsed_overrides.insert("property".into(), 0.0);
        store.begin_frame(1);
        assert_eq!(store.transition("property", 0.0, 0.0, timing), 10.0);
        store.end_frame();
        store.elapsed_overrides.insert("property".into(), 120.0);
        store.begin_frame(2);
        assert_eq!(store.transition("property", 0.0, 0.0, timing), 5.0);
    }
    #[test]
    fn a_finished_keyframe_returns_to_its_underlying_style_without_forwards_fill() {
        let mut store = Store::default();
        store.begin_frame(0);
        store.keyframe_with_base(
            "halo",
            "mounted",
            "flash-halo",
            Curve::EdgeOut,
            &[(0.0, 1.0), (1.0, 1.25)],
            0.6,
        );
        store.end_frame();
        store.begin_frame(900);
        assert_eq!(
            store.keyframe_with_base(
                "halo",
                "mounted",
                "flash-halo",
                Curve::EdgeOut,
                &[(0.0, 1.0), (1.0, 1.25)],
                0.6
            ),
            0.6
        );
    }
    #[test]
    fn a_still_store_demands_no_frame() {
        let mut store = Store::default();
        store.begin_frame(0);
        store.transition("settled", 1.0, 1.0, Timing::new("dot-tint", Curve::Ease));
        store.end_frame();
        assert_eq!(store.frame_demand(), FrameDemand::Idle);
    }
    #[test]
    fn a_looping_animation_alone_is_paced_at_the_ambient_rate() {
        let mut store = Store::default();
        store.begin_frame(0);
        store.cycle("ring/a/tile", "Waiting", "ring-breathe");
        store.end_frame();
        assert_eq!(store.frame_demand(), FrameDemand::Ambient);
    }
    #[test]
    fn an_in_flight_transition_runs_at_the_display_rate_even_beside_a_loop() {
        let timing = Timing::new("dot-tint", Curve::Ease);
        let mut store = Store::default();
        store.begin_frame(0);
        store.transition("tint", 0.0, 0.0, timing);
        store.end_frame();
        store.begin_frame(10);
        store.cycle("ring/a/tile", "Running", "ring-orbit");
        store.transition("tint", 1.0, 0.0, timing);
        store.end_frame();
        assert_eq!(store.frame_demand(), FrameDemand::Continuous);
        store.begin_frame(10_000);
        store.cycle("ring/a/tile", "Running", "ring-orbit");
        store.transition("tint", 1.0, 0.0, timing);
        store.end_frame();
        assert_eq!(store.frame_demand(), FrameDemand::Ambient);
    }
    #[test]
    fn a_finite_keyframe_runs_at_the_display_rate_until_it_ends() {
        let frames = [(0.0, 1.0), (1.0, 1.25)];
        let mut store = Store::default();
        store.begin_frame(0);
        store.keyframe("halo", "mounted", "flash-halo", Curve::EdgeOut, &frames);
        store.end_frame();
        assert_eq!(store.frame_demand(), FrameDemand::Continuous);
        store.begin_frame(900);
        store.keyframe("halo", "mounted", "flash-halo", Curve::EdgeOut, &frames);
        store.end_frame();
        assert_eq!(store.frame_demand(), FrameDemand::Idle);
    }
    #[test]
    fn an_offscreen_loop_keeps_its_phase_without_demanding_frames() {
        let mut store = Store::default();
        store.begin_frame(0);
        store.cycle_with_delay("spin", "mounted", "spin", 0.0);
        store.end_frame();
        store.begin_frame(300);
        let hidden = store.offscreen_cycle_with_delay("spin", "mounted", "spin", 0.0);
        store.end_frame();
        assert_eq!(store.frame_demand(), FrameDemand::Idle);
        store.begin_frame(300);
        let shown = store.cycle_with_delay("spin", "mounted", "spin", 0.0);
        store.end_frame();
        assert_eq!(hidden, shown);
        assert_eq!(shown, 300.0 / ms("spin"));
    }
    #[test]
    fn a_paused_clock_demands_no_frame() {
        let mut store = Store {
            paused: true,
            ..Store::default()
        };
        store.begin_frame(0);
        store.cycle("ring/a/tile", "Waiting", "ring-breathe");
        store.end_frame();
        assert_eq!(store.frame_demand(), FrameDemand::Idle);
    }
}
