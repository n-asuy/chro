//! Times the existing root child without introducing a layout node or style.
//! Layout dispatch includes the framework's root layout computation and the
//! gap before child prepaint. Child paint excludes deferred roots and GPU work.

use super::{LaunchMetrics, RootFramePhases};
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, Window,
};
use ui_core::host::Tick;

pub(super) struct MeasuredRoot {
    child: AnyElement,
    metrics: LaunchMetrics,
    activity: &'static str,
    phases: RootFramePhases,
}

impl MeasuredRoot {
    pub(super) fn new(child: AnyElement, metrics: LaunchMetrics, activity: &'static str) -> Self {
        Self {
            child,
            metrics,
            activity,
            phases: RootFramePhases::default(),
        }
    }
}

impl Element for MeasuredRoot {
    type RequestLayoutState = Tick;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Tick) {
        let started = self.metrics.now();
        let layout = self.child.request_layout(window, cx);
        let finished = self.metrics.now();
        self.phases.request_layout = finished.saturating_duration_since(started);
        (layout, finished)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        layout_finished: &mut Tick,
        window: &mut Window,
        cx: &mut App,
    ) {
        let started = self.metrics.now();
        self.phases.layout_dispatch_gap = started.saturating_duration_since(*layout_finished);
        self.child.prepaint(window, cx);
        self.phases.prepaint = self.metrics.now().saturating_duration_since(started);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Tick,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let started = self.metrics.now();
        self.child.paint(window, cx);
        self.phases.paint = self.metrics.now().saturating_duration_since(started);
        self.metrics.record_frame_work(
            self.phases.request_layout
                + self.phases.layout_dispatch_gap
                + self.phases.prepaint
                + self.phases.paint,
        );
        self.metrics
            .root_frames
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.metrics
            .runtime
            .lock()
            .unwrap()
            .finish_root_phases(self.activity, self.phases);
    }
}
