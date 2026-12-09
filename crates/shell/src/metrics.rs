//! Launch metrics. `first_window_visible` is the product requirement;
//! `interactive_ready` is a separate milestone. Marks are logged with the
//! elapsed time since process start.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ui_core::host::Tick;

use serde::Serialize;

pub mod idle;
mod root_frame;

const MAX_RUNTIME_SAMPLES: usize = 5_000;
// Keep all ten scopes across both 120 Hz gestures and their settling frames.
const MAX_WORK_SAMPLES: usize = 50_000;
const FRAME_BUDGET: Duration = Duration::from_micros(16_667);
const PRESENT_BUDGET: Duration = Duration::from_micros(33_334);
const INPUT_BUDGET: Duration = Duration::from_millis(100);

/// The ticks measurements are taken against; any thread may read it.
pub type TimeSource = Arc<dyn Fn() -> Tick + Send + Sync>;

/// Told about each launch milestone with its elapsed milliseconds.
pub type MarkObserver = Arc<dyn Fn(&'static str, u64) + Send + Sync>;

#[derive(Clone)]
pub struct LaunchMetrics {
    start: Tick,
    now: TimeSource,
    observer: Option<MarkObserver>,
    marked: Arc<Mutex<HashMap<&'static str, u64>>>,
    runtime: Arc<Mutex<RuntimeRecorder>>,
    startup_metadata: Arc<AtomicU8>,
    root_frames: Arc<AtomicU64>,
    frame_work_nanos: Arc<AtomicU64>,
    enabled: bool,
}

impl LaunchMetrics {
    /// Measurements from `start` on the ticks `now` reads; recording only
    /// when `enabled` (launch milestones are always kept).
    pub fn new(start: Tick, now: TimeSource, enabled: bool) -> Self {
        Self {
            start,
            now,
            observer: None,
            marked: Arc::new(Mutex::new(HashMap::new())),
            runtime: Arc::new(Mutex::new(RuntimeRecorder::new(enabled))),
            startup_metadata: Arc::new(AtomicU8::new(0)),
            root_frames: Arc::new(AtomicU64::new(0)),
            frame_work_nanos: Arc::new(AtomicU64::new(0)),
            enabled,
        }
    }

    /// Metrics that keep launch milestones but record no samples, on a
    /// clock that stands still: for a host that does not measure.
    pub fn disabled() -> Self {
        Self::new(Tick(0), Arc::new(|| Tick(0)), false)
    }

    /// Calls `observer` with every launch milestone and its elapsed
    /// milliseconds, after it is recorded.
    pub fn with_mark_observer(mut self, observer: MarkObserver) -> Self {
        self.observer = Some(observer);
        self
    }

    /// The current tick of the metrics' time source.
    pub fn now(&self) -> Tick {
        (self.now)()
    }

    fn elapsed(&self) -> Duration {
        self.now().saturating_duration_since(self.start)
    }

    /// The recorded samples as they stand, for a host's periodic report.
    pub fn runtime_handle(&self) -> std::sync::Weak<Mutex<impl RuntimeSource>> {
        Arc::downgrade(&self.runtime)
    }

    pub fn mark(&self, name: &'static str) {
        let elapsed_ms = self.elapsed().as_millis() as u64;
        let mut marked = self.marked.lock().unwrap();
        if marked.contains_key(name) {
            return;
        }
        marked.insert(name, elapsed_ms);
        drop(marked);
        let received = match name {
            "projects_received_ms" => 1,
            "sessions_published_ms" => 2,
            "ui_state_received_ms" => 4,
            _ => 0,
        };
        if received != 0 {
            self.startup_metadata.fetch_or(received, Ordering::Release);
        }
        match &self.observer {
            Some(observer) => observer(name, elapsed_ms),
            None => tracing::info!(target: "chro_launch", metric = name, elapsed_ms),
        }
    }

    /// Empty authoritative results count as received; backend health alone
    /// does not imply that the sidebar's real metadata has arrived.
    pub fn startup_metadata_received(&self) -> bool {
        self.startup_metadata.load(Ordering::Acquire) == 7
    }

    pub fn launch_snapshot(&self) -> LaunchSnapshot {
        let mut milestones = self
            .marked
            .lock()
            .unwrap()
            .iter()
            .map(|(name, elapsed_ms)| LaunchMilestone {
                name,
                elapsed_ms: *elapsed_ms,
            })
            .collect::<Vec<_>>();
        milestones.sort_by_key(|milestone| (milestone.elapsed_ms, milestone.name));
        LaunchSnapshot {
            elapsed_ms: self.elapsed().as_millis() as u64,
            milestones,
        }
    }

    /// Mark an input edge. Completion uses the next-frame callback scheduled
    /// by a shell render that started after this edge. This is a submission
    /// and scheduling proxy, not a GPU scanout timestamp. Labels omit content.
    pub fn begin_input(&self, label: &'static str) {
        if !self.enabled {
            return;
        }
        let now = self.now();
        self.runtime.lock().unwrap().begin_input(label, now);
    }

    /// Record one shell view-construction frame. Pending inputs wait for the
    /// next native callback rather than completing at view construction.
    pub fn finish_render(&self, started: Tick, dirty_surfaces: usize, activity: &'static str) {
        if !self.enabled {
            return;
        }
        let now = self.now();
        self.record_frame_work(now.saturating_duration_since(started));
        self.runtime
            .lock()
            .unwrap()
            .finish_render(now, started, dirty_surfaces, activity);
    }

    /// Called at the next native callback after this render's frame is drawn.
    /// Includes layout, paint, platform submission and callback scheduling,
    /// without asserting that a display scanout has occurred.
    pub fn finish_present(&self, started: Tick, activity: &'static str) {
        if !self.enabled {
            return;
        }
        let now = self.now();
        self.runtime
            .lock()
            .unwrap()
            .finish_present(now, started, activity);
    }

    pub fn runtime_snapshot(&self) -> RuntimeSnapshot {
        self.runtime.lock().unwrap().snapshot()
    }

    /// Cumulative painted roots, independent of bounded diagnostic retention.
    /// Reading this counter never requests another frame.
    pub fn root_frame_count(&self) -> u64 {
        self.root_frames.load(Ordering::Relaxed)
    }

    pub fn frame_work_nanos(&self) -> u64 {
        self.frame_work_nanos.load(Ordering::Relaxed)
    }

    fn record_frame_work(&self, duration: Duration) {
        self.frame_work_nanos.fetch_add(
            duration.as_nanos().min(u128::from(u64::MAX)) as u64,
            Ordering::Relaxed,
        );
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn work_started(&self) -> Option<Tick> {
        self.enabled.then(|| self.now())
    }

    pub fn finish_work(&self, started: Option<Tick>, scope: &'static str, activity: &'static str) {
        if let Some(started) = started {
            let duration = self.now().saturating_duration_since(started);
            self.runtime
                .lock()
                .unwrap()
                .finish_work(scope, activity, duration);
        }
    }

    pub fn measure_work<T>(
        &self,
        scope: &'static str,
        activity: &'static str,
        work: impl FnOnce() -> T,
    ) -> T {
        let started = self.work_started();
        let value = work();
        self.finish_work(started, scope, activity);
        value
    }

    /// Forward the child's layout ID and all element phases unchanged. The
    /// normal application takes the original element without a wrapper.
    pub fn measure_root(
        &self,
        element: gpui::AnyElement,
        activity: &'static str,
    ) -> gpui::AnyElement {
        use gpui::IntoElement as _;
        if !self.enabled {
            return element;
        }
        root_frame::MeasuredRoot::new(element, self.clone(), activity).into_any_element()
    }
}

/// Samples a host reads for its periodic report.
pub trait RuntimeSource {
    fn snapshot(&self) -> RuntimeSnapshot;
}

impl RuntimeSource for RuntimeRecorder {
    fn snapshot(&self) -> RuntimeSnapshot {
        RuntimeRecorder::snapshot(self)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct RootFramePhases {
    request_layout: Duration,
    layout_dispatch_gap: Duration,
    prepaint: Duration,
    paint: Duration,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LaunchSnapshot {
    pub elapsed_ms: u64,
    pub milestones: Vec<LaunchMilestone>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct LaunchMilestone {
    pub name: &'static str,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RuntimeSample {
    Frame {
        activity: &'static str,
        duration: Duration,
        dirty_surfaces: usize,
    },
    Present {
        activity: &'static str,
        duration: Duration,
    },
    Cadence {
        activity: &'static str,
        duration: Duration,
    },
    Input {
        label: &'static str,
        latency: Duration,
    },
}

#[derive(Clone, Debug)]
struct PendingInput {
    label: &'static str,
    started: Tick,
}

#[derive(Debug)]
struct RuntimeRecorder {
    enabled: bool,
    pending_inputs: VecDeque<PendingInput>,
    samples: VecDeque<RuntimeSample>,
    last_present: Option<(&'static str, Tick)>,
    root_phases: VecDeque<(&'static str, RootFramePhases)>,
    dropped_input_count: u64,
    work: VecDeque<(&'static str, &'static str, Duration)>,
}

impl RuntimeRecorder {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            pending_inputs: VecDeque::new(),
            samples: VecDeque::new(),
            last_present: None,
            root_phases: VecDeque::new(),
            dropped_input_count: 0,
            work: VecDeque::new(),
        }
    }

    fn begin_input(&mut self, label: &'static str, now: Tick) {
        if !self.enabled {
            return;
        }
        // A gesture burst should not grow without bound before GPUI schedules
        // its coalesced render.
        if self.pending_inputs.len() == 128 {
            self.pending_inputs.pop_front();
            self.dropped_input_count += 1;
        }
        self.pending_inputs.push_back(PendingInput {
            label,
            started: now,
        });
    }

    fn finish_render(
        &mut self,
        now: Tick,
        started: Tick,
        dirty_surfaces: usize,
        activity: &'static str,
    ) {
        if !self.enabled {
            return;
        }
        let frame_duration = now.saturating_duration_since(started);
        self.push(RuntimeSample::Frame {
            activity,
            duration: frame_duration,
            dirty_surfaces,
        });
        if frame_duration > FRAME_BUDGET {
            tracing::debug!(
                target: "chro_perf",
                duration_ms = frame_duration.as_secs_f64() * 1_000.0,
                dirty_surfaces,
                "frame budget exceeded"
            );
        }
    }

    fn finish_present(&mut self, now: Tick, started: Tick, activity: &'static str) {
        if !self.enabled {
            return;
        }
        let duration = now.saturating_duration_since(started);
        self.push(RuntimeSample::Present { activity, duration });
        if let Some((previous_activity, previous)) = self.last_present.replace((activity, now)) {
            if previous_activity == activity {
                self.push(RuntimeSample::Cadence {
                    activity,
                    duration: now.saturating_duration_since(previous),
                });
            }
        }
        if duration > PRESENT_BUDGET {
            tracing::debug!(
                target: "chro_perf",
                duration_ms = duration.as_secs_f64() * 1_000.0,
                "present budget exceeded"
            );
        }
        // A callback belongs to the frame whose view construction began at
        // `started`. Inputs received after that point need a later frame.
        while self
            .pending_inputs
            .front()
            .is_some_and(|input| input.started <= started)
        {
            let input = self.pending_inputs.pop_front().unwrap();
            let latency = now.saturating_duration_since(input.started);
            if latency > INPUT_BUDGET {
                tracing::debug!(
                    target: "chro_perf",
                    action = input.label,
                    latency_ms = latency.as_secs_f64() * 1_000.0,
                    "input latency budget exceeded"
                );
            }
            self.push(RuntimeSample::Input {
                label: input.label,
                latency,
            });
        }
    }

    fn push(&mut self, sample: RuntimeSample) {
        if self.samples.len() == MAX_RUNTIME_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    fn finish_root_phases(&mut self, activity: &'static str, phases: RootFramePhases) {
        if !self.enabled {
            return;
        }
        if self.root_phases.len() == MAX_RUNTIME_SAMPLES {
            self.root_phases.pop_front();
        }
        self.root_phases.push_back((activity, phases));
    }

    fn finish_work(&mut self, scope: &'static str, activity: &'static str, duration: Duration) {
        if !self.enabled {
            return;
        }
        if self.work.len() == MAX_WORK_SAMPLES {
            self.work.pop_front();
        }
        self.work.push_back((scope, activity, duration));
    }

    fn snapshot(&self) -> RuntimeSnapshot {
        let mut frames = Vec::new();
        let mut presents = Vec::new();
        let mut inputs = Vec::new();
        let mut inputs_by_label = BTreeMap::<&'static str, Vec<Duration>>::new();
        let mut frames_by_activity = BTreeMap::<&'static str, Vec<Duration>>::new();
        let mut presents_by_activity = BTreeMap::<&'static str, Vec<Duration>>::new();
        let mut cadence_by_activity = BTreeMap::<&'static str, Vec<Duration>>::new();
        let mut frame_budget_exceeded = 0;
        let mut long_frames = 0;
        let mut present_budget_exceeded = 0;
        let mut input_budget_exceeded = 0;
        let mut max_dirty_surfaces = 0;
        for sample in &self.samples {
            match sample {
                RuntimeSample::Frame {
                    activity,
                    duration,
                    dirty_surfaces,
                } => {
                    frames.push(*duration);
                    frames_by_activity
                        .entry(activity)
                        .or_default()
                        .push(*duration);
                    frame_budget_exceeded += usize::from(*duration > FRAME_BUDGET);
                    long_frames += usize::from(*duration >= Duration::from_millis(50));
                    max_dirty_surfaces = max_dirty_surfaces.max(*dirty_surfaces);
                }
                RuntimeSample::Present { activity, duration } => {
                    presents.push(*duration);
                    presents_by_activity
                        .entry(activity)
                        .or_default()
                        .push(*duration);
                    present_budget_exceeded += usize::from(*duration > PRESENT_BUDGET);
                }
                RuntimeSample::Cadence { activity, duration } => {
                    cadence_by_activity
                        .entry(activity)
                        .or_default()
                        .push(*duration);
                }
                RuntimeSample::Input { label, latency } => {
                    inputs.push(*latency);
                    inputs_by_label.entry(label).or_default().push(*latency);
                    input_budget_exceeded += usize::from(*latency > INPUT_BUDGET);
                }
            }
        }
        RuntimeSnapshot {
            enabled: self.enabled,
            retained_samples: self.samples.len(),
            frame: Distribution::from_samples(frames),
            present: Distribution::from_samples(presents),
            input: Distribution::from_samples(inputs),
            input_by_label: inputs_by_label
                .into_iter()
                .map(|(label, samples)| (label, Distribution::from_samples(samples)))
                .collect(),
            frame_by_activity: distributions_by_activity(frames_by_activity),
            present_by_activity: distributions_by_activity(presents_by_activity),
            cadence_by_activity: distributions_by_activity(cadence_by_activity),
            frame_budget_exceeded,
            long_frames,
            present_budget_exceeded,
            input_budget_exceeded,
            max_dirty_surfaces,
            root_phases_by_activity: self.root_phase_distributions(),
            dropped_input_count: self.dropped_input_count,
            pending_input_count: self.pending_inputs.len(),
            work_by_activity: self.work_distributions(),
        }
    }

    fn root_phase_distributions(&self) -> BTreeMap<&'static str, RootPhaseDistributions> {
        let mut groups = BTreeMap::<&'static str, Vec<RootFramePhases>>::new();
        for (activity, phases) in &self.root_phases {
            groups.entry(activity).or_default().push(*phases);
        }
        groups
            .into_iter()
            .map(|(activity, phases)| {
                (
                    activity,
                    RootPhaseDistributions {
                        request_layout: Distribution::from_samples(
                            phases.iter().map(|phase| phase.request_layout).collect(),
                        ),
                        layout_dispatch_gap: Distribution::from_samples(
                            phases
                                .iter()
                                .map(|phase| phase.layout_dispatch_gap)
                                .collect(),
                        ),
                        prepaint: Distribution::from_samples(
                            phases.iter().map(|phase| phase.prepaint).collect(),
                        ),
                        paint: Distribution::from_samples(
                            phases.iter().map(|phase| phase.paint).collect(),
                        ),
                    },
                )
            })
            .collect()
    }

    fn work_distributions(&self) -> BTreeMap<&'static str, BTreeMap<&'static str, Distribution>> {
        let mut groups = BTreeMap::<&'static str, BTreeMap<&'static str, Vec<Duration>>>::new();
        for (scope, activity, duration) in &self.work {
            groups
                .entry(activity)
                .or_default()
                .entry(scope)
                .or_default()
                .push(*duration);
        }
        groups
            .into_iter()
            .map(|(activity, scopes)| (activity, distributions_by_activity(scopes)))
            .collect()
    }
}

fn distributions_by_activity(
    groups: BTreeMap<&'static str, Vec<Duration>>,
) -> BTreeMap<&'static str, Distribution> {
    groups
        .into_iter()
        .map(|(label, samples)| (label, Distribution::from_samples(samples)))
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Distribution {
    pub count: usize,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
}

impl Distribution {
    fn from_samples(mut samples: Vec<Duration>) -> Self {
        samples.sort_unstable();
        Self {
            count: samples.len(),
            p50_ms: percentile_ms(&samples, 50),
            p95_ms: percentile_ms(&samples, 95),
            p99_ms: percentile_ms(&samples, 99),
            max_ms: samples
                .last()
                .map_or(0.0, |duration| duration.as_secs_f64() * 1_000.0),
        }
    }
}

fn percentile_ms(samples: &[Duration], percentile: usize) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let index = (samples.len() * percentile).div_ceil(100).saturating_sub(1);
    samples[index].as_secs_f64() * 1_000.0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct RootPhaseDistributions {
    pub request_layout: Distribution,
    pub layout_dispatch_gap: Distribution,
    pub prepaint: Distribution,
    pub paint: Distribution,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct RuntimeSnapshot {
    pub enabled: bool,
    pub retained_samples: usize,
    pub frame: Distribution,
    pub present: Distribution,
    pub input: Distribution,
    pub input_by_label: BTreeMap<&'static str, Distribution>,
    pub frame_by_activity: BTreeMap<&'static str, Distribution>,
    pub present_by_activity: BTreeMap<&'static str, Distribution>,
    pub cadence_by_activity: BTreeMap<&'static str, Distribution>,
    pub frame_budget_exceeded: usize,
    pub long_frames: usize,
    pub present_budget_exceeded: usize,
    pub input_budget_exceeded: usize,
    pub max_dirty_surfaces: usize,
    pub root_phases_by_activity: BTreeMap<&'static str, RootPhaseDistributions>,
    pub dropped_input_count: u64,
    pub pending_input_count: usize,
    pub work_by_activity: BTreeMap<&'static str, BTreeMap<&'static str, Distribution>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Metrics that record, on a clock standing one second after launch.
    fn test_metrics() -> LaunchMetrics {
        LaunchMetrics::new(Tick(0), Arc::new(|| Tick(1_000_000)), true)
    }

    #[test]
    fn measured_work_runs_once_with_identical_results_when_recording_is_disabled() {
        for enabled in [false, true] {
            let metrics = LaunchMetrics {
                start: Tick(0),
                now: Arc::new(|| Tick(0)),
                observer: None,
                marked: Arc::new(Mutex::new(HashMap::new())),
                runtime: Arc::new(Mutex::new(RuntimeRecorder::new(enabled))),
                startup_metadata: Arc::new(AtomicU8::new(0)),
                root_frames: Arc::new(AtomicU64::new(0)),
                frame_work_nanos: Arc::new(AtomicU64::new(0)),
                enabled,
            };
            let mut calls = 0;
            let value = metrics.measure_work("element", "resize-left", || {
                calls += 1;
                42
            });
            assert_eq!(value, 42);
            assert_eq!(calls, 1);
            assert_eq!(
                metrics.runtime.lock().unwrap().work.len(),
                usize::from(enabled)
            );
        }
    }

    #[test]
    fn work_scopes_preserve_gesture_boundaries_and_do_not_evict_frame_samples() {
        let base = Tick(1_000_000_000);
        let mut recorder = RuntimeRecorder::new(true);
        recorder.finish_render(
            base.saturating_add(Duration::from_millis(2)),
            base,
            1,
            "resize-left",
        );
        for milliseconds in [1, 3, 10] {
            recorder.finish_work(
                "accessibility-tree",
                "resize-left",
                Duration::from_millis(milliseconds),
            );
        }
        recorder.finish_work(
            "accessibility-submit",
            "resize-left",
            Duration::from_millis(100),
        );
        recorder.finish_work("accessibility-tree", "other", Duration::from_secs(1));
        let snapshot = recorder.snapshot();
        assert_eq!(
            snapshot.work_by_activity["resize-left"]["accessibility-tree"].p50_ms,
            3.0
        );
        assert_eq!(
            snapshot.work_by_activity["resize-left"]["accessibility-tree"].max_ms,
            10.0
        );
        assert_eq!(
            snapshot.work_by_activity["resize-left"]["accessibility-submit"].p95_ms,
            100.0
        );
        for _ in 0..MAX_WORK_SAMPLES + 1 {
            recorder.finish_work("other", "other", Duration::ZERO);
        }
        assert_eq!(recorder.work.len(), MAX_WORK_SAMPLES);
        assert_eq!(recorder.snapshot().frame.count, 1);
    }

    #[test]
    fn a_stalled_input_burst_is_bounded_and_reports_every_discarded_edge() {
        let base = Tick(1_000_000_000);
        let mut recorder = RuntimeRecorder::new(true);
        for _ in 0..241 {
            recorder.begin_input("pointer", base);
        }
        let snapshot = recorder.snapshot();
        assert_eq!(snapshot.pending_input_count, 128);
        assert_eq!(snapshot.dropped_input_count, 113);
        recorder.finish_present(
            base.saturating_add(Duration::from_secs(2)),
            base,
            "resize-left",
        );
        let snapshot = recorder.snapshot();
        assert_eq!(snapshot.input.count, 128);
        assert_eq!(snapshot.pending_input_count, 0);
        assert_eq!(snapshot.dropped_input_count, 113);
        assert_eq!(snapshot.input_budget_exceeded, 128);
        assert_eq!(snapshot.input.max_ms, 2000.0);
    }

    #[test]
    fn root_phase_samples_are_bounded_separate_from_frames_and_grouped_by_gesture() {
        let base = Tick(1_000_000_000);
        let mut recorder = RuntimeRecorder::new(true);
        recorder.finish_render(
            base.saturating_add(Duration::from_millis(3)),
            base,
            1,
            "resize-left",
        );
        for millis in [1, 2, 20] {
            recorder.finish_root_phases(
                "resize-left",
                RootFramePhases {
                    request_layout: Duration::from_millis(millis),
                    layout_dispatch_gap: Duration::from_millis(millis + 1),
                    prepaint: Duration::from_millis(millis + 2),
                    paint: Duration::from_millis(millis + 3),
                },
            );
        }
        recorder.finish_root_phases(
            "other",
            RootFramePhases {
                paint: Duration::from_secs(1),
                ..RootFramePhases::default()
            },
        );
        let snapshot = recorder.snapshot();
        let phases = &snapshot.root_phases_by_activity["resize-left"];
        assert_eq!(phases.request_layout.p50_ms, 2.0);
        assert_eq!(phases.layout_dispatch_gap.p95_ms, 21.0);
        assert_eq!(phases.prepaint.max_ms, 22.0);
        assert_eq!(phases.paint.p95_ms, 23.0);
        assert_eq!(phases.paint.count, 3);
        assert_eq!(snapshot.frame.count, 1);
        for _ in 0..MAX_RUNTIME_SAMPLES + 1 {
            recorder.finish_root_phases("other", RootFramePhases::default());
        }
        assert_eq!(recorder.root_phases.len(), MAX_RUNTIME_SAMPLES);
        assert_eq!(recorder.snapshot().frame.count, 1);
    }

    #[test]
    fn an_older_frame_callback_does_not_complete_a_later_input() {
        let base = Tick(1_000_000_000);
        let mut recorder = RuntimeRecorder::new(true);
        recorder.begin_input("composer", base.saturating_add(Duration::from_millis(8)));
        recorder.finish_present(
            base.saturating_add(Duration::from_millis(12)),
            base,
            "other",
        );
        assert_eq!(recorder.snapshot().input.count, 0);
        recorder.finish_present(
            base.saturating_add(Duration::from_millis(25)),
            base.saturating_add(Duration::from_millis(16)),
            "other",
        );
        let snapshot = recorder.snapshot();
        assert_eq!(snapshot.input.count, 1);
        assert_eq!(snapshot.input_by_label["composer"].p95_ms, 17.0);
    }

    #[test]
    fn interaction_frames_keep_their_own_percentiles_maxima_and_callback_cadence() {
        let base = Tick(1_000_000_000);
        let mut recorder = RuntimeRecorder::new(true);
        recorder.finish_render(
            base.saturating_add(Duration::from_millis(5)),
            base,
            1,
            "resize-left",
        );
        recorder.finish_present(
            base.saturating_add(Duration::from_millis(8)),
            base,
            "resize-left",
        );
        recorder.finish_render(
            base.saturating_add(Duration::from_millis(21)),
            base.saturating_add(Duration::from_millis(16)),
            1,
            "resize-left",
        );
        recorder.finish_present(
            base.saturating_add(Duration::from_millis(24)),
            base.saturating_add(Duration::from_millis(16)),
            "resize-left",
        );
        recorder.finish_render(
            base.saturating_add(Duration::from_millis(100)),
            base,
            1,
            "other",
        );
        recorder.finish_present(
            base.saturating_add(Duration::from_millis(110)),
            base,
            "other",
        );
        let snapshot = recorder.snapshot();
        assert_eq!(snapshot.frame.max_ms, 100.0);
        assert_eq!(snapshot.frame_by_activity["resize-left"].p95_ms, 5.0);
        assert_eq!(snapshot.frame_by_activity["resize-left"].max_ms, 5.0);
        assert_eq!(snapshot.present_by_activity["resize-left"].max_ms, 8.0);
        assert_eq!(snapshot.cadence_by_activity["resize-left"].count, 1);
        assert_eq!(snapshot.cadence_by_activity["resize-left"].p95_ms, 16.0);
        assert!(!snapshot.cadence_by_activity.contains_key("other"));
    }

    #[test]
    fn a_launch_milestone_is_recorded_only_once_across_clones() {
        let metrics = test_metrics();
        let clone = metrics.clone();
        metrics.mark("interactive_ready_ms");
        clone.mark("interactive_ready_ms");
        assert_eq!(metrics.marked.lock().unwrap().len(), 1);
        let snapshot = metrics.launch_snapshot();
        assert_eq!(snapshot.milestones.len(), 1);
        assert_eq!(snapshot.milestones[0].name, "interactive_ready_ms");
        assert!(snapshot.milestones[0].elapsed_ms >= 1_000);
    }

    #[test]
    fn a_ready_backend_is_not_a_real_sidebar_without_all_initial_metadata() {
        for stages in [
            [
                "projects_received_ms",
                "sessions_published_ms",
                "ui_state_received_ms",
            ],
            [
                "ui_state_received_ms",
                "projects_received_ms",
                "sessions_published_ms",
            ],
            [
                "sessions_published_ms",
                "ui_state_received_ms",
                "projects_received_ms",
            ],
        ] {
            let metrics = test_metrics();
            metrics.mark("interactive_ready_ms");
            assert!(!metrics.startup_metadata_received());
            let observer = metrics.clone();
            for (index, stage) in stages.into_iter().enumerate() {
                observer.mark(stage);
                assert_eq!(metrics.startup_metadata_received(), index == 2);
            }
        }
    }

    #[test]
    fn runtime_samples_are_bounded_and_percentiles_use_nearest_rank() {
        let base = Tick(1_000_000_000);
        let mut recorder = RuntimeRecorder::new(true);
        for millis in [1, 2, 3, 4, 20] {
            recorder.finish_render(
                base.saturating_add(Duration::from_millis(millis)),
                base,
                millis as usize,
                "other",
            );
        }
        let snapshot = recorder.snapshot();
        assert_eq!(snapshot.frame.count, 5);
        assert_eq!(snapshot.frame.p50_ms, 3.0);
        assert_eq!(snapshot.frame.p95_ms, 20.0);
        assert_eq!(snapshot.frame_budget_exceeded, 1);
        assert_eq!(snapshot.max_dirty_surfaces, 20);

        for index in 0..(MAX_RUNTIME_SAMPLES + 20) {
            recorder.push(RuntimeSample::Frame {
                duration: Duration::from_millis(index as u64),
                dirty_surfaces: 1,
                activity: "other",
            });
        }
        assert_eq!(recorder.samples.len(), MAX_RUNTIME_SAMPLES);
    }

    #[test]
    fn input_is_measured_to_the_next_callback_and_slow_edges_remain_visible() {
        let base = Tick(1_000_000_000);
        let mut recorder = RuntimeRecorder::new(true);
        recorder.begin_input("key", base);
        recorder.begin_input("pointer", base.saturating_add(Duration::from_millis(10)));
        recorder.finish_render(
            base.saturating_add(Duration::from_millis(25)),
            base.saturating_add(Duration::from_millis(20)),
            2,
            "other",
        );
        assert_eq!(recorder.snapshot().input.count, 0);
        recorder.finish_present(
            base.saturating_add(Duration::from_millis(25)),
            base.saturating_add(Duration::from_millis(20)),
            "other",
        );
        let snapshot = recorder.snapshot();
        assert_eq!(snapshot.present.count, 1);
        assert_eq!(snapshot.present.p95_ms, 5.0);
        assert_eq!(snapshot.input.count, 2);
        assert_eq!(snapshot.input.p50_ms, 15.0);
        assert_eq!(snapshot.input.p95_ms, 25.0);
        assert_eq!(snapshot.input_by_label["key"].count, 1);
        assert_eq!(snapshot.input_by_label["key"].p95_ms, 25.0);
        assert_eq!(snapshot.input_by_label["pointer"].p95_ms, 15.0);

        recorder.begin_input("slow", base);
        let delayed = Duration::from_secs(1);
        recorder.finish_render(
            base.saturating_add(delayed + Duration::from_millis(1)),
            base.saturating_add(delayed),
            1,
            "other",
        );
        recorder.finish_present(
            base.saturating_add(delayed + Duration::from_millis(1)),
            base.saturating_add(delayed),
            "other",
        );
        let snapshot = recorder.snapshot();
        assert_eq!(snapshot.input.count, 3);
        assert!((snapshot.input_by_label["slow"].max_ms - 1001.0).abs() < 0.000001);
        assert_eq!(snapshot.input_budget_exceeded, 1);
    }

    #[test]
    fn disabled_runtime_recorder_has_zero_hot_path_growth() {
        let base = Tick(1_000_000_000);
        let mut recorder = RuntimeRecorder::new(false);
        recorder.begin_input("key", base);
        recorder.finish_render(
            base.saturating_add(Duration::from_secs(1)),
            base,
            99,
            "other",
        );
        recorder.finish_present(base.saturating_add(Duration::from_secs(1)), base, "other");
        recorder.finish_root_phases("other", RootFramePhases::default());
        recorder.finish_work("other", "other", Duration::from_secs(1));
        assert_eq!(recorder.work.capacity(), 0);
        assert_eq!(recorder.root_phases.capacity(), 0);
        assert_eq!(recorder.snapshot(), RuntimeSnapshot::default());
    }
}
