use futures::StreamExt as _;
use gpui::{AsyncApp, WindowHandle};
use ui_core::host::{
    Handle, HostError, Rect, SurfaceCommand, SurfaceEvent, SurfaceFrame, SurfaceKind, SurfaceSpec,
};
use wasm_bindgen_test::wasm_bindgen_test;

use super::*;
use crate::test_support::{Enclosure, Pane, sleep, within};

async fn window() -> (AsyncApp, WindowHandle<Pane>, WebSurfaces) {
    crate::test_support::gpui_window().await
}

fn show(app: &mut AsyncApp, window: WindowHandle<Pane>, shown: Option<Handle>) {
    window
        .update(app, |pane, _, cx| {
            pane.shown = shown;
            cx.notify();
        })
        .expect("update the pane");
}

fn show_in(
    app: &mut AsyncApp,
    window: WindowHandle<Pane>,
    shown: Option<Handle>,
    enclosure: Enclosure,
) {
    window
        .update(app, |pane, _, cx| {
            pane.shown = shown;
            pane.enclosure = enclosure;
            cx.notify();
        })
        .expect("update the pane");
}

/// The element GPUI's web platform placed the surface's frame in.
fn host_of(frame: &web_sys::HtmlIFrameElement) -> Option<web_sys::HtmlElement> {
    frame
        .parent_element()
        .map(wasm_bindgen::JsCast::unchecked_into)
}

fn frame_of(surfaces: &WebSurfaces, id: Handle) -> web_sys::HtmlIFrameElement {
    surfaces
        .registry
        .surface(id)
        .unwrap()
        .frame
        .element()
        .clone()
}

fn suppressed(suppressed: bool) -> SurfaceFrame {
    let rect = Rect {
        x: 10.0,
        y: 20.0,
        width: 300.0,
        height: 200.0,
    };
    SurfaceFrame {
        bounds: rect,
        clip: rect,
        z_index: 0,
        visible: true,
        suppressed,
        device_scale: 1.0,
    }
}

#[wasm_bindgen_test]
async fn a_surface_shows_as_a_native_view_where_its_element_is_painted() {
    let (mut app, window, surfaces) = window().await;
    let drawing = SurfaceSpec {
        kind: SurfaceKind::Excalidraw,
        resource: "{}".into(),
        init_script: None,
        scale: 1.0,
        rotation_degrees: 0,
    };
    let (id, mut events) = surfaces
        .create_surface(drawing.clone())
        .await
        .expect("create");
    let frame = frame_of(&surfaces, id);
    assert!(
        !frame.is_connected(),
        "nothing shows before the owner paints it"
    );
    assert!(matches!(
        surfaces.surface_command(id, SurfaceCommand::Focus).await,
        Err(HostError::InvalidInput(_))
    ));

    show(&mut app, window, Some(id));
    let host = within(10_000, async {
        loop {
            if let Some(host) = host_of(&frame).filter(|host| !host.hidden()) {
                return host;
            }
            sleep(50).await;
        }
    })
    .await;
    assert_eq!(
        within(20_000, events.next()).await,
        Some(Ok(SurfaceEvent::Ready))
    );
    let placed = within(5_000, async {
        loop {
            let rect = host.get_bounding_client_rect();
            if (rect.width() - 300.0).abs() < 1.0 {
                return rect;
            }
            sleep(50).await;
        }
    })
    .await;
    // Window pixels start at GPUI's canvas, wherever the page put it.
    let canvas = crate::js::document()
        .unwrap()
        .query_selector("canvas")
        .unwrap()
        .expect("GPUI's canvas")
        .get_bounding_client_rect();
    let (left, top) = (placed.left() - canvas.left(), placed.top() - canvas.top());
    assert!((left - 10.0).abs() < 1.0, "left {left}");
    assert!((top - 20.0).abs() < 1.0, "top {top}");
    assert!(
        (placed.height() - 200.0).abs() < 1.0,
        "height {}",
        placed.height()
    );

    // Focus through the host moves keyboard input into the frame.
    surfaces
        .surface_command(id, SurfaceCommand::Focus)
        .await
        .expect("focus");
    sleep(100).await;
    let active = crate::js::document().unwrap().active_element();
    assert_eq!(
        active.map(wasm_bindgen::JsValue::from),
        Some(frame.clone().into())
    );

    // A suppressed surface is not painted, so it is hidden and inert.
    surfaces.surface_frame(id, suppressed(true)).unwrap();
    show(&mut app, window, Some(id));
    within(5_000, async {
        while !host.hidden() {
            sleep(50).await;
        }
    })
    .await;
    assert!(host.has_attribute("inert"));
    surfaces.surface_frame(id, suppressed(false)).unwrap();
    show(&mut app, window, Some(id));
    within(5_000, async {
        while host.hidden() {
            sleep(50).await;
        }
    })
    .await;

    // Destroying ends the stream and retires the handle for good.
    surfaces.destroy_surface(id).await.expect("destroy");
    show(&mut app, window, None);
    assert_eq!(within(5_000, events.next()).await, None);
    assert_eq!(
        surfaces.surface_frame(id, suppressed(false)),
        Err(HostError::StaleHandle(id))
    );
    for command in [SurfaceCommand::Reload, SurfaceCommand::Script("1".into())] {
        assert_eq!(
            surfaces.surface_command(id, command).await,
            Err(HostError::StaleHandle(id))
        );
    }
    assert_eq!(
        surfaces.destroy_surface(id).await,
        Err(HostError::StaleHandle(id))
    );
    within(5_000, async {
        while frame.is_connected() {
            sleep(50).await;
        }
    })
    .await;

    // Keyboard focus went into the frame; give it back to the page.
    crate::js::window().unwrap().focus().unwrap();

    let (next, _events) = surfaces.create_surface(drawing).await.unwrap();
    assert!(next.0 > id.0, "handles are never reused");
    assert!(matches!(
        surfaces
            .create_surface(SurfaceSpec {
                kind: SurfaceKind::Browser,
                resource: "https://example.com/".into(),
                init_script: None,
                scale: 1.0,
                rotation_degrees: 0,
            })
            .await,
        Err(HostError::Unsupported)
    ));
    assert!(matches!(
        surfaces
            .surface_command(next, SurfaceCommand::Navigate("/x".into()))
            .await,
        Err(HostError::InvalidInput(_))
    ));
}

/// What the last frame left visible of surface `id`, as the probe asks.
fn visible(
    app: &mut AsyncApp,
    window: WindowHandle<Pane>,
    surfaces: &WebSurfaces,
    id: Handle,
) -> Option<Vec<gpui::Bounds<gpui::Pixels>>> {
    gpui::AppContext::update_window(app, window.into(), |_, window, _| {
        surfaces.visible_region(id, window)
    })
    .expect("the window")
}

#[wasm_bindgen_test]
async fn the_visible_region_is_what_the_last_frame_showed() {
    let (mut app, window, surfaces) = window().await;
    let (id, mut events) = surfaces
        .create_surface(SurfaceSpec {
            kind: SurfaceKind::Excalidraw,
            resource: "{}".into(),
            init_script: None,
            scale: 1.0,
            rotation_degrees: 0,
        })
        .await
        .expect("create");
    assert_eq!(
        visible(&mut app, window, &surfaces, Handle(u64::MAX)),
        None,
        "an unknown surface has no report"
    );
    assert_eq!(
        visible(&mut app, window, &surfaces, id),
        Some(Vec::new()),
        "nothing shows before the owner paints it"
    );

    show(&mut app, window, Some(id));
    assert_eq!(
        within(20_000, events.next()).await,
        Some(Ok(SurfaceEvent::Ready))
    );
    let shown = gpui::Bounds::new(
        gpui::point(gpui::px(10.), gpui::px(20.)),
        gpui::size(gpui::px(300.), gpui::px(200.)),
    );
    within(5_000, async {
        while visible(&mut app, window, &surfaces, id) != Some(vec![shown]) {
            sleep(50).await;
        }
    })
    .await;

    show(&mut app, window, None);
    within(5_000, async {
        while visible(&mut app, window, &surfaces, id) != Some(Vec::new()) {
            sleep(50).await;
        }
    })
    .await;
    surfaces.destroy_surface(id).await.expect("destroy");
}

/// Whether a surface shown in `enclosure` gets its frame on the page.
async fn shows_in(enclosure: Enclosure) -> bool {
    let (mut app, window, surfaces) = window().await;
    let (id, _events) = surfaces
        .create_surface(SurfaceSpec {
            kind: SurfaceKind::Excalidraw,
            resource: "{}".into(),
            init_script: None,
            scale: 1.0,
            rotation_degrees: 0,
        })
        .await
        .expect("create");
    let frame = frame_of(&surfaces, id);
    show_in(&mut app, window, Some(id), enclosure);
    let mut shown = false;
    for _ in 0..100 {
        shown = host_of(&frame).is_some_and(|host| !host.hidden());
        if shown {
            break;
        }
        sleep(50).await;
    }
    show_in(&mut app, window, None, Enclosure::Bare);
    surfaces.destroy_surface(id).await.expect("destroy");
    shown
}

#[wasm_bindgen_test]
async fn a_surface_in_a_bordered_card_shows() {
    // The shell's editor, viewers and previews all sit in its pane card.
    assert!(
        shows_in(Enclosure::Card).await,
        "the surface shows inside its card"
    );
}

#[wasm_bindgen_test]
async fn a_surface_in_a_card_inside_a_card_shows() {
    assert!(
        shows_in(Enclosure::CardInCard).await,
        "the surface shows inside nested cards"
    );
}

#[wasm_bindgen_test]
async fn a_surface_under_a_translucent_ancestor_shows() {
    assert!(
        shows_in(Enclosure::TranslucentCard).await,
        "the surface shows under a translucent ancestor"
    );
}
