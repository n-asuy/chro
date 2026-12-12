//! One child surface a view shows (a preview, a document viewer, an editor,
//! a drawing): the host creates it the first time the view shows it and
//! again whenever what it shows changes, and destroys it with the slot.
//!
//! The slot hands each event the surface reports (its messages, a focus or
//! Escape request, an error, a browser's address) to the listener its owner
//! set, when the event arrives. It keeps only whether the surface is ready.

use std::cell::RefCell;
use std::rc::Rc;

use browser_view::SurfaceMount;
use futures::StreamExt as _;
use gpui::{
    AnyElement, AnyWindowHandle, App, Bounds, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Task, Window,
};
use ui_core::host::{
    Handle, Host, HostError, Rect, SurfaceCommand, SurfaceEvent, SurfaceFrame, SurfaceSpec,
};

/// A view's child surface. Clones share the surface.
#[derive(Clone, Default)]
pub struct SurfaceSlot(Rc<RefCell<SlotState>>);

/// What an owner runs, on the foreground, for each event its surface
/// reports. It holds the owner weakly: the slot lives inside the owner.
type SurfaceListener = Rc<dyn Fn(&SurfaceEvent, &mut App)>;

#[derive(Default)]
struct SlotState {
    host: Option<Rc<dyn Host>>,
    /// Polls the host's command futures; the window's foreground executor.
    executor: Option<gpui::ForegroundExecutor>,
    /// What the surface shows, or is being created to show.
    spec: Option<SurfaceSpec>,
    handle: Option<Handle>,
    /// Counts creations, so a late answer for a replaced spec is dropped.
    generation: u64,
    ready: bool,
    visible: bool,
    suppressed: bool,
    listener: Option<SurfaceListener>,
    /// The role the owner gives the surface (`file-surface`), which the
    /// parity probe reports it by; only probe builds read it.
    #[cfg_attr(not(feature = "parity-probe"), allow(dead_code))]
    role: Option<&'static str>,
    /// The mount the surface was last shown through, which the parity
    /// probe asks what of the surface stays visible.
    #[cfg_attr(not(feature = "parity-probe"), allow(dead_code))]
    mount: Option<Rc<dyn SurfaceMount>>,
    _events: Option<Task<()>>,
}

impl SlotState {
    /// Destroys the current surface, if any, and forgets what it reported.
    fn release(&mut self) {
        if let (Some(host), Some(handle)) = (self.host.clone(), self.handle.take()) {
            let destroyed = host.destroy_surface(handle);
            // The host hides the surface when called; the future reports.
            drop(destroyed);
        }
        self._events = None;
        self.ready = false;
        self.visible = false;
    }

    fn send_frame(&self) {
        let (Some(host), Some(handle)) = (&self.host, self.handle) else {
            return;
        };
        let empty = Rect {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        };
        // The mount element places the surface; this frame carries only
        // whether the view shows it and whether something covers it.
        if let Err(error) = host.surface_frame(
            handle,
            SurfaceFrame {
                bounds: empty,
                clip: empty,
                z_index: 0,
                visible: self.visible,
                suppressed: self.suppressed,
                device_scale: 1.0,
            },
        ) {
            tracing::debug!(%error, "surface frame not applied");
        }
    }
}

impl Drop for SlotState {
    fn drop(&mut self) {
        self.release();
    }
}

/// Whether `next` needs a new surface rather than the one showing `current`.
fn needs_new_surface(current: &SurfaceSpec, next: &SurfaceSpec) -> bool {
    current.kind != next.kind
        || current.resource != next.resource
        || current.init_script != next.init_script
}

impl SurfaceSlot {
    pub fn new() -> Self {
        Self::default()
    }

    /// Gives the surface the role the parity probe reports it by; a surface
    /// without one is reported by its kind.
    pub fn with_role(self, role: &'static str) -> Self {
        self.0.borrow_mut().role = Some(role);
        self
    }

    /// The element showing `spec`. Laying it out the first time, or with a
    /// spec that shows something else, asks `host` for a new surface; the
    /// element is empty until the host answers. A changed scale or rotation
    /// is applied to the surface as it is.
    pub fn element(
        &self,
        spec: SurfaceSpec,
        host: Rc<dyn Host>,
        mount: Rc<dyn SurfaceMount>,
    ) -> AnyElement {
        SlotElement {
            slot: self.clone(),
            show: Some(PendingShow { spec, host, mount }),
            child: None,
        }
        .into_any_element()
    }

    /// The mount's element for the surface showing `spec`, after creating
    /// or transforming the surface as needed.
    fn show(
        &self,
        spec: SurfaceSpec,
        host: Rc<dyn Host>,
        mount: &Rc<dyn SurfaceMount>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let mut state = self.0.borrow_mut();
        let current = state.spec.clone();
        match current {
            Some(current) if !needs_new_surface(&current, &spec) => {
                if (current.scale, current.rotation_degrees) != (spec.scale, spec.rotation_degrees)
                {
                    if let Some(handle) = state.handle {
                        let transform = host.surface_command(
                            handle,
                            SurfaceCommand::Transform {
                                scale: spec.scale,
                                rotation_degrees: spec.rotation_degrees,
                            },
                        );
                        cx.foreground_executor()
                            .spawn(async move {
                                if let Err(error) = transform.await {
                                    tracing::warn!(%error, "surface transform failed");
                                }
                            })
                            .detach();
                    }
                    state.spec = Some(spec);
                }
            }
            _ => {
                state.release();
                state.host = Some(host.clone());
                state.executor = Some(cx.foreground_executor().clone());
                state.spec = Some(spec.clone());
                state.generation += 1;
                let generation = state.generation;
                let created = host.create_surface(spec);
                let slot = Rc::downgrade(&self.0);
                let window_handle = window.window_handle();
                state._events = Some(cx.spawn(async move |cx| {
                    let (handle, mut events) = match created.await {
                        Ok(created) => created,
                        Err(error) => {
                            let current = slot
                                .upgrade()
                                .filter(|slot| slot.borrow().generation == generation);
                            if let Some(slot) = current {
                                deliver(&slot, SurfaceEvent::Error(error.to_string()), cx);
                            }
                            return;
                        }
                    };
                    {
                        let Some(slot) = slot.upgrade() else {
                            return;
                        };
                        let mut state = slot.borrow_mut();
                        if state.generation != generation {
                            drop(state.host.as_ref().map(|host| host.destroy_surface(handle)));
                            return;
                        }
                        state.handle = Some(handle);
                    }
                    refresh(window_handle, cx);
                    while let Some(event) = events.next().await {
                        let Some(slot) = slot.upgrade() else {
                            return;
                        };
                        let event =
                            event.unwrap_or_else(|error| SurfaceEvent::Error(error.to_string()));
                        deliver(&slot, event, cx);
                    }
                }));
            }
        }
        let Some(handle) = state.handle else {
            return gpui::Empty.into_any_element();
        };
        state.visible = true;
        state.mount = Some(mount.clone());
        drop(state);
        mount.element(handle)
    }

    /// Runs `listener` for every event the surface reports from now on,
    /// after the slot recorded it. The listener must hold its owner weakly.
    pub fn set_listener(&self, listener: impl Fn(&SurfaceEvent, &mut App) + 'static) {
        self.0.borrow_mut().listener = Some(Rc::new(listener));
    }

    /// Whether the host has shown the surface at least once.
    pub fn is_mounted(&self) -> bool {
        self.0.borrow().ready
    }

    /// Whether the view showed the surface since it last hid it.
    pub fn is_visible(&self) -> bool {
        let state = self.0.borrow();
        state.visible && state.handle.is_some()
    }

    /// Hides the surface until the view shows it again.
    pub fn hide(&self) {
        let mut state = self.0.borrow_mut();
        if state.visible {
            state.visible = false;
            state.send_frame();
        }
    }

    /// Keeps the surface from taking input or painting over something
    /// that covers it, such as a modal dialog.
    pub fn set_suppressed(&self, suppressed: bool) {
        let mut state = self.0.borrow_mut();
        if state.suppressed != suppressed {
            state.suppressed = suppressed;
            state.send_frame();
        }
    }

    /// Sends `command` to the surface; an absent surface or a refused
    /// command is reported in the log.
    pub fn command(&self, command: SurfaceCommand) {
        let state = self.0.borrow();
        let (Some(host), Some(handle), Some(executor)) =
            (state.host.clone(), state.handle, state.executor.clone())
        else {
            return;
        };
        drop(state);
        let sent = host.surface_command(handle, command);
        executor
            .spawn(async move {
                if let Err(error) = sent.await {
                    tracing::debug!(%error, "surface command not applied");
                }
            })
            .detach();
    }

    /// Moves a browser surface to `url` in place: the surface keeps its
    /// history, and showing `url` next does not replace it.
    pub fn navigate(&self, url: String) {
        if let Some(spec) = self.0.borrow_mut().spec.as_mut() {
            spec.resource = url.clone();
        }
        self.command(SurfaceCommand::Navigate(url));
    }

    /// Gives keyboard input to the surface.
    pub fn focus(
        &self,
        mount: &Rc<dyn SurfaceMount>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<(), HostError> {
        let handle = self.0.borrow().handle.ok_or(HostError::InvalidInput(
            "a surface that has not been shown yet cannot take keyboard focus".into(),
        ))?;
        mount.focus(handle, window, cx)
    }

    /// Destroys the surface now; the next element call creates a new one.
    pub fn release(&self) {
        let mut state = self.0.borrow_mut();
        state.release();
        state.spec = None;
    }
}

/// What the next layout shows, and through which host and mount.
struct PendingShow {
    spec: SurfaceSpec,
    host: Rc<dyn Host>,
    mount: Rc<dyn SurfaceMount>,
}

/// Lays out the slot's surface where the view puts it. The slot fills the
/// box the view gives it whether or not a surface shows there (none has been
/// created yet, or the platform has no native views), so its bounds are the
/// surface's laid-out bounds on every platform.
struct SlotElement {
    slot: SurfaceSlot,
    show: Option<PendingShow>,
    child: Option<AnyElement>,
}

impl Element for SlotElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut child = match self.show.take() {
            Some(PendingShow { spec, host, mount }) => {
                self.slot.show(spec, host, &mount, window, cx)
            }
            None => gpui::Empty.into_any_element(),
        };
        let child_layout = child.request_layout(window, cx);
        self.child = Some(child);
        let mut style = gpui::Style::default();
        style.size.width = gpui::relative(1.).into();
        style.size.height = gpui::relative(1.).into();
        (window.request_layout(style, [child_layout], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        #[cfg(feature = "parity-probe")]
        {
            let state = self.slot.0.borrow();
            if let Some(spec) = state.spec.as_ref() {
                let name = state
                    .role
                    .unwrap_or_else(|| crate::parity_probe::surface_kind_name(spec.kind));
                let shown = state.mount.clone().zip(state.handle);
                crate::parity_probe::record_surface(
                    window.window_handle().window_id(),
                    name,
                    bounds,
                    shown,
                );
            }
        }
        #[cfg(not(feature = "parity-probe"))]
        let _ = bounds;
        if let Some(child) = &mut self.child {
            child.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(child) = &mut self.child {
            child.paint(window, cx);
        }
    }
}

/// Hands `event` to the owner's listener with the slot released, so the
/// listener may read or command the slot.
fn deliver(slot: &RefCell<SlotState>, event: SurfaceEvent, cx: &mut gpui::AsyncApp) {
    let listener = {
        let mut state = slot.borrow_mut();
        state.ready |= event == SurfaceEvent::Ready;
        state.listener.clone()
    };
    if let Some(listener) = listener {
        cx.update(|cx| listener(&event, cx));
    }
}

fn refresh(window: AnyWindowHandle, cx: &mut gpui::AsyncApp) {
    use gpui::AppContext as _;
    let _ = cx.update_window(window, |_, window, _| window.refresh());
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui_core::host::SurfaceKind;

    fn spec(resource: &str, scale: f32) -> SurfaceSpec {
        SurfaceSpec {
            kind: SurfaceKind::Html,
            resource: resource.into(),
            init_script: None,
            scale,
            rotation_degrees: 0,
        }
    }

    #[test]
    fn only_content_changes_replace_the_surface() {
        let current = spec("/preview?_r=1", 1.0);
        assert!(!needs_new_surface(&current, &spec("/preview?_r=1", 2.0)));
        assert!(needs_new_surface(&current, &spec("/preview?_r=2", 1.0)));
        let mut script = current.clone();
        script.init_script = Some("window.x = 1".into());
        assert!(needs_new_surface(&current, &script));
        let mut kind = current.clone();
        kind.kind = SurfaceKind::Pdf;
        assert!(needs_new_surface(&current, &kind));
    }

    /// The probe reports a painted surface under its owner's role, and asks
    /// the mount that shows it what the drawn frame left visible.
    #[cfg(feature = "parity-probe")]
    #[gpui::test]
    fn the_probe_asks_the_mount_what_stays_visible_of_a_painted_surface(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{
            div, point, px, size, AppContext as _, ParentElement as _, Render, Styled as _,
        };

        /// Reports the visible part of every surface it shows as its left
        /// half, keyed by handle so the probe must ask for the right one.
        struct HalfVisible;
        impl SurfaceMount for HalfVisible {
            fn element(&self, _id: Handle) -> AnyElement {
                div().size_full().into_any_element()
            }
            fn focus(&self, _: Handle, _: &mut Window, _: &mut App) -> Result<(), HostError> {
                Ok(())
            }
            fn visible_region(&self, id: Handle, _: &Window) -> Option<Vec<Bounds<Pixels>>> {
                Some(vec![Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(id.0 as f32), px(100.)),
                )])
            }
        }

        struct Shows {
            slot: SurfaceSlot,
            host: Rc<dyn Host>,
            mount: Rc<dyn SurfaceMount>,
        }
        impl Render for Shows {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div().size(px(200.)).child(self.slot.element(
                    spec("/preview?_r=1", 1.0),
                    self.host.clone(),
                    self.mount.clone(),
                ))
            }
        }

        let slot = SurfaceSlot::new().with_role("file-surface");
        {
            // A surface the host already created for this spec.
            let mut state = slot.0.borrow_mut();
            state.spec = Some(spec("/preview?_r=1", 1.0));
            state.handle = Some(Handle(100));
        }
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let host: Rc<dyn Host> = Rc::new(crate::shell::test_host::TestHost::new(clock));
        let window = cx.add_window(|_, _| Shows {
            slot: slot.clone(),
            host,
            mount: Rc::new(HalfVisible),
        });
        let window_id = window.window_id();
        crate::parity_probe::begin_collecting(window_id);
        cx.update_window(window.into(), |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
        let collected = crate::parity_probe::take_collected(window_id);
        assert_eq!(collected.surfaces.len(), 1, "{collected:?}");
        let surface = &collected.surfaces[0];
        assert_eq!(surface.name, "file-surface");
        assert_eq!(
            crate::parity_probe::bounds_array(surface.bounds),
            [0., 0., 200., 200.]
        );
        let visible = cx
            .update_window(window.into(), |_, window, _| surface.visible_region(window))
            .unwrap();
        assert_eq!(visible, Some(vec![[0., 0., 100., 100.]]));
    }

    /// With no surface showing (none created, or no native views on the
    /// platform), the probe still reports the box the view gives the slot.
    #[cfg(feature = "parity-probe")]
    #[gpui::test]
    fn a_slot_without_a_surface_reports_the_box_the_view_gives_it(cx: &mut gpui::TestAppContext) {
        use gpui::{div, px, AppContext as _, ParentElement as _, Render, Styled as _};

        struct NoSurface;
        impl SurfaceMount for NoSurface {
            fn element(&self, _id: Handle) -> AnyElement {
                gpui::Empty.into_any_element()
            }
            fn focus(&self, _: Handle, _: &mut Window, _: &mut App) -> Result<(), HostError> {
                Err(HostError::Unsupported)
            }
        }
        struct Shows {
            slot: SurfaceSlot,
            host: Rc<dyn Host>,
        }
        impl Render for Shows {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
                    .size(px(300.))
                    .child(div().size(px(200.)).ml(px(40.)).child(self.slot.element(
                        spec("/preview?_r=1", 1.0),
                        self.host.clone(),
                        Rc::new(NoSurface),
                    )))
            }
        }

        let slot = SurfaceSlot::new().with_role("file-surface");
        // The host has not answered, so no surface shows.
        slot.0.borrow_mut().spec = Some(spec("/preview?_r=1", 1.0));
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let host: Rc<dyn Host> = Rc::new(crate::shell::test_host::TestHost::new(clock));
        let window = cx.add_window(|_, _| Shows {
            slot: slot.clone(),
            host,
        });
        let window_id = window.window_id();
        crate::parity_probe::begin_collecting(window_id);
        cx.update_window(window.into(), |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
        let collected = crate::parity_probe::take_collected(window_id);
        assert_eq!(collected.surfaces.len(), 1, "{collected:?}");
        assert_eq!(
            crate::parity_probe::bounds_array(collected.surfaces[0].bounds),
            [40., 0., 200., 200.]
        );
    }

    /// The owner hears each event when it arrives, after the slot recorded
    /// it, without polling the slot.
    #[gpui::test]
    fn the_listener_hears_each_event_when_it_arrives(cx: &mut gpui::TestAppContext) {
        use gpui::{div, px, AppContext as _, ParentElement as _, Render, Styled as _};

        struct NoMount;
        impl SurfaceMount for NoMount {
            fn element(&self, _id: Handle) -> AnyElement {
                gpui::Empty.into_any_element()
            }
            fn focus(&self, _: Handle, _: &mut Window, _: &mut App) -> Result<(), HostError> {
                Ok(())
            }
        }
        struct Shows {
            slot: SurfaceSlot,
            host: Rc<dyn Host>,
        }
        impl Render for Shows {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div().size(px(100.)).child(self.slot.element(
                    spec("https://a.test/", 1.0),
                    self.host.clone(),
                    Rc::new(NoMount),
                ))
            }
        }

        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let host = Rc::new(crate::shell::test_host::TestHost::with_surfaces(clock));
        let slot = SurfaceSlot::new();
        let heard = Rc::new(RefCell::new(Vec::new()));
        slot.set_listener({
            let heard = heard.clone();
            move |event, _cx| heard.borrow_mut().push(event.clone())
        });
        let window = cx.add_window({
            let slot = slot.clone();
            let host: Rc<dyn Host> = host.clone();
            move |_, _| Shows { slot, host }
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(host.created_surfaces().len(), 1);

        host.report(0, SurfaceEvent::Ready);
        host.report(0, SurfaceEvent::Url("https://b.test/".into()));
        cx.run_until_parked();
        assert_eq!(
            *heard.borrow(),
            [
                SurfaceEvent::Ready,
                SurfaceEvent::Url("https://b.test/".into())
            ]
        );
        assert!(slot.is_mounted());

        slot.command(SurfaceCommand::Back);
        cx.run_until_parked();
        assert_eq!(host.surface_commands(), [(Handle(1), SurfaceCommand::Back)]);
    }
}
