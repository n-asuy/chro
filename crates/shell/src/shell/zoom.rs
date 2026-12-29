//! View > Zoom In, Zoom Out and Actual Size, and the trackpad pinch on the
//! expanded Mermaid diagram. A command reaches one surface, chosen by
//! [`crate::pane_zoom::zoom_target`]; the window chrome never scales.

use super::*;
use crate::pane_zoom::{self, ActiveContent, ZoomCommand, ZoomTarget};

impl ChroShell {
    /// The surface a zoom command would reach now.
    pub(super) fn pane_zoom_target(&self) -> ZoomTarget {
        pane_zoom::zoom_target(
            self.conversation_views.expanded_mermaid.is_some(),
            self.active_zoom_content(),
        )
    }

    fn active_zoom_content(&self) -> ActiveContent {
        match self.workspace.layout.active_tab().map(|tab| &tab.kind) {
            Some(TabKind::File { path, .. }) => ActiveContent::File {
                media: editor_view::media_viewer_for(path),
                html_preview: editor_view::detect_document_kind(path, false)
                    == editor_view::DocumentKind::Html
                    && self
                        .active_file_resource()
                        .is_some_and(|resource| self.file_editor_preview.contains(&resource)),
            },
            Some(TabKind::Browser { .. }) => ActiveContent::Browser,
            Some(TabKind::Terminal { .. }) => ActiveContent::Terminal,
            _ => ActiveContent::Other,
        }
    }

    /// Applies `command` to the focused content. Returns false only when the
    /// active surface has nothing to scale (such as an audio player).
    pub fn apply_pane_zoom(&mut self, command: ZoomCommand, cx: &mut Context<Self>) -> bool {
        let factor = match command {
            ZoomCommand::In => Some(1.25),
            ZoomCommand::Out => Some(0.8),
            ZoomCommand::Reset => None,
        };
        if self.zoom_open_svg(factor, cx) {
            return true;
        }
        match self.pane_zoom_target() {
            ZoomTarget::MermaidModal => self.zoom_expanded_mermaid(command, cx),
            ZoomTarget::Editor => match command {
                ZoomCommand::In => self.step_editor_font_size(1, cx),
                ZoomCommand::Out => self.step_editor_font_size(-1, cx),
                ZoomCommand::Reset => self
                    .set_editor_font_size(backend_protocol::EditorConfig::default().font_size, cx),
            },
            ZoomTarget::Media | ZoomTarget::HtmlPreview => {
                let Some(resource) = self.active_file_resource() else {
                    return false;
                };
                // The SVG document owns the live pinch scale. Send a relative
                // step (or reset) even if the shell's page scale is still 1.
                if resource
                    .relative_path
                    .to_ascii_lowercase()
                    .ends_with(".svg")
                {
                    let script = format!("window.chroSvgZoom?.({});", factor.unwrap_or_default());
                    self.file_view_slot(&resource)
                        .command(ui_core::host::SurfaceCommand::Script(script));
                    return true;
                }
                self.apply_file_media_action(
                    resource,
                    match command {
                        ZoomCommand::In => FileMediaAction::ZoomIn,
                        ZoomCommand::Out => FileMediaAction::ZoomOut,
                        ZoomCommand::Reset => FileMediaAction::Reset,
                    },
                    cx,
                );
            }
            ZoomTarget::Browser => {
                let Some(session) = self
                    .workspace
                    .layout
                    .active_tab()
                    .map(|tab| tab.id)
                    .and_then(|tab_id| self.browser_sessions.get_mut(&tab_id))
                else {
                    return false;
                };
                session.page_scale =
                    pane_zoom::step_scale(pane_zoom::PAGE_ZOOM, session.page_scale, command);
                cx.notify();
            }
            ZoomTarget::Terminal => {
                let Some(terminal_id) =
                    self.workspace
                        .layout
                        .active_tab()
                        .and_then(|tab| match &tab.kind {
                            TabKind::Terminal { terminal_id, .. } => Some(*terminal_id),
                            _ => None,
                        })
                else {
                    return false;
                };
                let Some(session) = self.terminal_sessions.get(&terminal_id).cloned() else {
                    return false;
                };
                session.update(cx, |session, cx| {
                    match command {
                        ZoomCommand::In => session.zoom_in(cx),
                        ZoomCommand::Out => session.zoom_out(cx),
                        ZoomCommand::Reset => session.reset_zoom(cx),
                    };
                });
            }
            ZoomTarget::Conversation => {
                self.conversation_views.scale = self.conversation_views.scale.step(command);
                // Row heights were measured at the old type size.
                self.conversation_views.invalidate_row_projections();
                cx.notify();
            }
            ZoomTarget::Unscalable => return false,
        }
        true
    }

    /// A transcript size (in px at 100%) at the current conversation scale.
    pub(super) fn conversation_size(&self, base: f32) -> f32 {
        self.conversation_views.scale.apply(base)
    }

    pub(super) fn zoom_expanded_mermaid(&mut self, command: ZoomCommand, cx: &mut Context<Self>) {
        let Some(expanded) = self.conversation_views.expanded_mermaid.as_mut() else {
            return;
        };
        let scale = pane_zoom::step_scale(pane_zoom::MERMAID_ZOOM, expanded.scale, command);
        Self::rescale_expanded_mermaid(expanded, scale, None);
        cx.notify();
    }

    /// Scales the expanded diagram by a pinch `factor`, keeping the point
    /// under the pointer where it is.
    pub(super) fn pinch_expanded_mermaid(
        &mut self,
        factor: f32,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(expanded) = self.conversation_views.expanded_mermaid.as_mut() else {
            return;
        };
        let policy = pane_zoom::MERMAID_ZOOM;
        let scale = (expanded.scale * factor).clamp(policy.min, policy.max);
        Self::rescale_expanded_mermaid(expanded, scale, Some(position));
        cx.notify();
    }

    /// Sets the diagram's scale and scrolls so the diagram point under
    /// `anchor` (the viewport center without one) stays put.
    fn rescale_expanded_mermaid(
        expanded: &mut ExpandedMermaidState,
        scale: f32,
        anchor: Option<Point<Pixels>>,
    ) {
        if scale == expanded.scale {
            return;
        }
        let ratio = scale / expanded.scale;
        expanded.scale = scale;
        let bounds = expanded.scroll.bounds();
        if bounds.size.width <= Pixels::ZERO || bounds.size.height <= Pixels::ZERO {
            return;
        }
        let anchor = anchor.map_or(
            (
                f32::from(bounds.size.width) / 2.0,
                f32::from(bounds.size.height) / 2.0,
            ),
            |position| {
                (
                    f32::from(position.x - bounds.origin.x),
                    f32::from(position.y - bounds.origin.y),
                )
            },
        );
        let offset = expanded.scroll.offset();
        expanded.scroll.set_offset(gpui::point(
            px(-pane_zoom::anchored_scroll(
                f32::from(-offset.x),
                anchor.0,
                MERMAID_EXPANDED_PADDING,
                ratio,
            )),
            px(-pane_zoom::anchored_scroll(
                f32::from(-offset.y),
                anchor.1,
                MERMAID_EXPANDED_PADDING,
                ratio,
            )),
        ));
    }

    /// Zoom In, Zoom Out and Actual Size from the View menu, their shortcuts
    /// and `chro desktop action`. A command the focused content does not take
    /// travels on, so a surface that zooms itself still receives it.
    pub(super) fn on_menu_zoom_in(
        &mut self,
        _: &crate::workspace_actions::ZoomIn,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.zoom_from_menu(ZoomCommand::In, cx);
    }

    pub(super) fn on_menu_zoom_out(
        &mut self,
        _: &crate::workspace_actions::ZoomOut,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.zoom_from_menu(ZoomCommand::Out, cx);
    }

    pub(super) fn on_menu_reset_zoom(
        &mut self,
        _: &crate::workspace_actions::ResetZoom,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.zoom_from_menu(ZoomCommand::Reset, cx);
    }

    fn zoom_from_menu(&mut self, command: ZoomCommand, cx: &mut Context<Self>) {
        if self.apply_pane_zoom(command, cx) {
            cx.stop_propagation();
        } else {
            cx.propagate();
        }
    }
}

/// The padding around the diagram inside the expanded modal's scroll area.
pub(super) const MERMAID_EXPANDED_PADDING: f32 = 24.0;

/// Zoom by gesture over the area `scroll` tracks: a trackpad pinch (a
/// magnify gesture on macOS) and the wheel with Control or Command held,
/// which is how browsers zoom and how other platforms report a touchpad
/// pinch. `zoom` gets the scale factor and the pointer position. The scroll
/// area takes wheel events before an element's own listeners, so both are
/// caught in the capture phase. Only the media viewers and the expanded
/// diagram zoom by gesture: text surfaces keep the wheel for scrolling.
pub(super) fn zoom_gesture(
    scroll: ScrollHandle,
    zoom: impl Fn(f32, Point<Pixels>, &mut App) + 'static,
) -> impl IntoElement {
    let zoom = Rc::new(zoom);
    canvas(
        // Capture precedes bubbling, including handlers on an overlay. Hit-test
        // the clipped region so a covered viewer cannot steal its gestures.
        {
            let scroll = scroll.clone();
            move |_, window, _| window.insert_hitbox(scroll.bounds(), gpui::HitboxBehavior::Normal)
        },
        move |_, hitbox, window, _| {
            let wheel_hitbox = hitbox.clone();
            let (wheel_scroll, wheel_zoom) = (scroll.clone(), zoom.clone());
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != gpui::DispatchPhase::Capture
                    || !(event.modifiers.control || event.modifiers.platform)
                    || !wheel_scroll.bounds().contains(&event.position)
                    || !wheel_hitbox.is_hovered_at(event.position, window)
                {
                    return;
                }
                cx.stop_propagation();
                let delta_y = -f32::from(event.delta.pixel_delta(px(16.0)).y);
                wheel_zoom(editor_view::pinch_zoom_factor(delta_y), event.position, cx);
            });
            let (pinch_scroll, pinch_zoom) = (scroll.clone(), zoom.clone());
            window.on_mouse_event(move |event: &gpui::PinchEvent, phase, window, cx| {
                if phase != gpui::DispatchPhase::Capture
                    || !pinch_scroll.bounds().contains(&event.position)
                    || !hitbox.is_hovered_at(event.position, window)
                {
                    return;
                }
                cx.stop_propagation();
                pinch_zoom(pane_zoom::magnify_factor(event.delta), event.position, cx);
            });
        },
    )
    .absolute()
    .size(px(0.0))
}

#[cfg(test)]
mod tests {
    use super::super::test_host::{open_fixture_project, open_window};
    use super::*;

    fn diagram() -> ExpandedMermaidState {
        ExpandedMermaidState {
            identity: "diagram".into(),
            diagram: crate::mermaid::MermaidDiagram {
                svg: String::new(),
                width: 400.0,
                height: 300.0,
            },
            scale: 1.0,
            scroll: ScrollHandle::new(),
        }
    }

    /// The View menu's actions, dispatched as `chro desktop action zoom-in`
    /// and the shortcuts dispatch them, step the transcript when no file,
    /// browser or terminal is in front, and Actual Size returns to 100%.
    #[gpui::test]
    fn zoom_actions_scale_the_transcript_by_default(cx: &mut gpui::TestAppContext) {
        let clock = std::rc::Rc::new(super::super::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        let scale = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| shell.read(cx).conversation_views.scale.get())
        };
        assert_eq!(
            cx.update(|_, cx| shell.read(cx).pane_zoom_target()),
            ZoomTarget::Conversation
        );
        for _ in 0..2 {
            cx.dispatch_action(crate::workspace_actions::ZoomIn);
        }
        assert_eq!(scale(cx), 1.25);
        cx.dispatch_action(crate::workspace_actions::ZoomOut);
        assert_eq!(scale(cx), 1.1);
        cx.dispatch_action(crate::workspace_actions::ResetZoom);
        assert_eq!(scale(cx), 1.0);
        cx.update(|_, cx| {
            shell.update(cx, |shell, _| {
                assert_eq!(shell.conversation_size(14.0), 14.0);
            })
        });
    }

    /// While the expanded diagram is open it takes every zoom command, and
    /// the transcript behind it keeps its size.
    #[gpui::test]
    fn the_expanded_diagram_takes_zoom_before_the_pane(cx: &mut gpui::TestAppContext) {
        let clock = std::rc::Rc::new(super::super::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.conversation_views.expanded_mermaid = Some(diagram());
                assert_eq!(shell.pane_zoom_target(), ZoomTarget::MermaidModal);
                assert!(shell.apply_pane_zoom(ZoomCommand::In, cx));
                assert!(shell.apply_pane_zoom(ZoomCommand::In, cx));
                let expanded = shell.conversation_views.expanded_mermaid.as_ref().unwrap();
                assert_eq!(expanded.scale, 1.563);
                assert_eq!(shell.conversation_views.scale.get(), 1.0);
                shell.pinch_expanded_mermaid(100.0, gpui::point(px(0.0), px(0.0)), cx);
                let expanded = shell.conversation_views.expanded_mermaid.as_ref().unwrap();
                assert_eq!(expanded.scale, pane_zoom::MERMAID_ZOOM.max);
                assert!(shell.apply_pane_zoom(ZoomCommand::Reset, cx));
                let expanded = shell.conversation_views.expanded_mermaid.as_ref().unwrap();
                assert_eq!(expanded.scale, 1.0);
            })
        });
    }

    /// A terminal tab steps its own font size from View > Zoom actions while
    /// leaving the conversation scale untouched.
    #[gpui::test]
    fn zoom_actions_scale_the_active_terminal_session(cx: &mut gpui::TestAppContext) {
        let clock = std::rc::Rc::new(super::super::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_terminal_tab(window, cx);
            });
        });
        assert_eq!(
            cx.update(|_, cx| shell.read(cx).pane_zoom_target()),
            ZoomTarget::Terminal
        );
        let font_size = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let shell = shell.read(cx);
                let terminal_id = shell
                    .workspace
                    .layout
                    .active_tab()
                    .and_then(|tab| match &tab.kind {
                        TabKind::Terminal { terminal_id, .. } => Some(*terminal_id),
                        _ => None,
                    })
                    .expect("terminal tab is active");
                shell.terminal_sessions[&terminal_id].read(cx).font_size()
            })
        };
        assert_eq!(font_size(cx), 12.5);
        cx.dispatch_action(crate::workspace_actions::ZoomIn);
        cx.dispatch_action(crate::workspace_actions::ZoomIn);
        assert_eq!(font_size(cx), 16.0);
        assert_eq!(
            cx.update(|_, cx| shell.read(cx).conversation_views.scale.get()),
            1.0
        );
        cx.dispatch_action(crate::workspace_actions::ZoomOut);
        assert_eq!(font_size(cx), 14.0);
        cx.dispatch_action(crate::workspace_actions::ResetZoom);
        assert_eq!(font_size(cx), 12.5);
    }
}
