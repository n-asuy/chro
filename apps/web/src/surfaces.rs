//! Child surfaces of the web client: editor, drawing, PDF, media and HTML
//! preview panes. Shared UI creates, commands and destroys them through
//! [`ui_core::host::Surfaces`] and puts them into the element tree through
//! [`browser_view::SurfaceMount`].
//!
//! Each surface is a DOM frame ([`crate::frames`]) shown as a GPUI native
//! view: the frame becomes one the first time its element is laid out, and
//! from then on GPUI's web platform places it at the painted bounds, clips it
//! to what nothing painted later covers, stacks it in paint order and hides
//! it whenever it is not painted. A suppressed surface, or one its owner
//! stops painting, is therefore hidden and takes no input. A surface's
//! messages are reported the moment its frame posts them.
//!
//! A surface belongs to the window its adapter was made for; its owner
//! destroys it before that window closes. Handles are never reused, so a
//! destroyed handle stays stale for good.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use browser_view::SurfaceMount;
use futures::channel::mpsc;
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, AsyncApp, Bounds, Element, ElementId,
    Focusable as _, GlobalElementId, InspectorElementId, IntoElement, LayoutId, NativeView, Pixels,
    Style, Window,
};
use ui_core::host::{
    Handle, HostError, HostFuture, HostStream, SurfaceCommand, SurfaceEvent, SurfaceFrame,
    SurfaceSpec, Surfaces,
};

use crate::WebTransport;
use crate::frames::{self, ChildFrame, EventSender};
use crate::js::ready;

/// The surfaces of one window, usable both as the host's [`Surfaces`] and
/// as the workspace's [`SurfaceMount`].
#[derive(Clone)]
pub struct WebSurfaces {
    app: AsyncApp,
    window: AnyWindowHandle,
    transport: WebTransport,
    registry: Rc<Registry>,
}

#[derive(Default)]
struct Registry {
    last: Cell<u64>,
    live: RefCell<HashMap<u64, Rc<Surface>>>,
}

struct Surface {
    frame: ChildFrame,
    /// Made from the frame the first time the surface's element is laid out.
    view: RefCell<Option<NativeView>>,
    events: EventSender,
    suppressed: Cell<bool>,
}

impl WebSurfaces {
    /// The surfaces of `window`. Previews ask `transport` for their
    /// capability, so they read with the session the transport holds.
    pub fn new(app: AsyncApp, window: AnyWindowHandle, transport: WebTransport) -> Self {
        Self {
            app,
            window,
            transport,
            registry: Rc::default(),
        }
    }
}

impl Registry {
    fn surface(&self, id: Handle) -> Result<Rc<Surface>, HostError> {
        self.live
            .borrow()
            .get(&id.0)
            .cloned()
            .ok_or(HostError::StaleHandle(id))
    }

    fn insert(&self, frame: ChildFrame, events: EventSender) -> Handle {
        let id = Handle(self.last.get() + 1);
        self.last.set(id.0);
        self.live.borrow_mut().insert(
            id.0,
            Rc::new(Surface {
                frame,
                view: RefCell::default(),
                events,
                suppressed: Cell::new(false),
            }),
        );
        id
    }

    /// GPUI places the frame from what is painted, so a frame here decides
    /// only suppression; a surface its owner does not paint is hidden anyway.
    fn frame(&self, id: Handle, frame: SurfaceFrame) -> Result<(), HostError> {
        self.surface(id)?.suppressed.set(frame.suppressed);
        Ok(())
    }

    fn command(&self, id: Handle, command: SurfaceCommand) -> Result<(), HostError> {
        let surface = self.surface(id)?;
        match command {
            // The web client has no browser surface (it streams the browser
            // instead), and only a browser moves through pages.
            SurfaceCommand::Navigate(_) | SurfaceCommand::Back | SurfaceCommand::Forward => Err(
                HostError::InvalidInput("only a browser surface moves through pages".into()),
            ),
            SurfaceCommand::Reload => {
                surface.frame.reload();
                Ok(())
            }
            SurfaceCommand::Script(script) => surface.frame.run_script(&script),
            SurfaceCommand::Transform {
                scale,
                rotation_degrees,
            } => surface.frame.transform(scale, rotation_degrees),
            SurfaceCommand::Focus => Err(HostError::InvalidInput(
                "focus is given through the window".into(),
            )),
        }
    }

    fn focus(&self, id: Handle, window: &mut Window, cx: &mut App) -> Result<(), HostError> {
        let surface = self.surface(id)?;
        let view = surface.view.borrow();
        let view = view.as_ref().ok_or_else(|| {
            HostError::InvalidInput(
                "a surface that has not been shown yet cannot take focus".into(),
            )
        })?;
        window.focus(&view.focus_handle(cx), cx);
        Ok(())
    }

    fn destroy(&self, id: Handle) -> Result<(), HostError> {
        let surface = self
            .live
            .borrow_mut()
            .remove(&id.0)
            .ok_or(HostError::StaleHandle(id))?;
        // An element of the frame on screen can outlive this call; the
        // stream ends and the document goes now.
        surface.events.close_channel();
        surface.view.borrow_mut().take();
        Ok(())
    }
}

impl Surfaces for WebSurfaces {
    fn create_surface(&self, spec: SurfaceSpec) -> HostFuture<(Handle, HostStream<SurfaceEvent>)> {
        if !(spec.scale.is_finite() && spec.scale > 0.0) {
            return ready(Err(HostError::InvalidInput(format!(
                "surface scale must be a positive number, not {}",
                spec.scale
            ))));
        }
        let transport = self.transport.clone();
        let registry = self.registry.clone();
        Box::pin(async move {
            let plan = frames::plan(&spec, &transport).await?;
            let (events, receiver) = mpsc::unbounded();
            let frame = ChildFrame::new(plan, events.clone())?;
            let id = registry.insert(frame, events);
            Ok((id, Box::pin(receiver) as HostStream<SurfaceEvent>))
        })
    }

    fn surface_frame(&self, id: Handle, frame: SurfaceFrame) -> Result<(), HostError> {
        self.registry.frame(id, frame)
    }

    fn surface_command(&self, id: Handle, command: SurfaceCommand) -> HostFuture<()> {
        if command != SurfaceCommand::Focus {
            return ready(self.registry.command(id, command));
        }
        // Focus runs when the future is polled, outside whatever update
        // issued it, because it updates the window.
        let mut app = self.app.clone();
        let window = self.window;
        let registry = self.registry.clone();
        Box::pin(async move {
            app.update_window(window, |_, window, cx| registry.focus(id, window, cx))
                .map_err(|error| HostError::Io(format!("{error:#}")))?
        })
    }

    fn destroy_surface(&self, id: Handle) -> HostFuture<()> {
        ready(self.registry.destroy(id))
    }
}

impl SurfaceMount for WebSurfaces {
    fn element(&self, id: Handle) -> AnyElement {
        match self.registry.surface(id) {
            Ok(surface) => MountedSurface(surface).into_any_element(),
            Err(_) => gpui::Empty.into_any_element(),
        }
    }

    fn focus(&self, id: Handle, window: &mut Window, cx: &mut App) -> Result<(), HostError> {
        self.registry.focus(id, window, cx)
    }

    /// What the page shows of the surface's frame: its native view's region,
    /// which is also where the browser places and clips the frame's host.
    fn visible_region(&self, id: Handle, window: &Window) -> Option<Vec<Bounds<Pixels>>> {
        let surface = self.registry.surface(id).ok()?;
        let view = surface.view.borrow();
        Some(
            view.as_ref()
                .map(|view| view.visible_region(window))
                .unwrap_or_default(),
        )
    }
}

/// The element of one live surface: its native view, made on first layout.
struct MountedSurface(Rc<Surface>);

impl Surface {
    /// The native view showing the frame, made now if this is the first
    /// layout. A window that cannot show one reports why, once.
    fn view(&self, window: &mut Window, cx: &mut App) -> Option<NativeView> {
        if let Some(view) = self.view.borrow().as_ref() {
            return Some(view.clone());
        }
        match gpui_web::native_view_from_element(self.frame.element().clone().into(), window, cx) {
            Ok(view) => {
                *self.view.borrow_mut() = Some(view.clone());
                Some(view)
            }
            Err(error) => {
                if !self.events.is_closed() {
                    let _ = self
                        .events
                        .unbounded_send(Ok(SurfaceEvent::Error(format!("{error:#}"))));
                    self.events.close_channel();
                }
                None
            }
        }
    }
}

impl Element for MountedSurface {
    /// The native view's element while the surface is shown.
    type RequestLayoutState = Option<AnyElement>;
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
        let mut style = Style::default();
        style.size.width = gpui::relative(1.).into();
        style.size.height = gpui::relative(1.).into();
        // A suppressed surface is laid out but not painted, which hides it.
        let shown = (!self.0.suppressed.get())
            .then(|| self.0.view(window, cx))
            .flatten()
            .map(IntoElement::into_any_element);
        match shown {
            Some(mut view) => {
                let child = view.request_layout(window, cx);
                (window.request_layout(style, [child], cx), Some(view))
            }
            None => (window.request_layout(style, [], cx), None),
        }
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        view: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(view) = view {
            view.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        view: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(view) = view {
            view.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests;
