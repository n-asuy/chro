//! What the window's file surfaces report, taken when it arrives: a
//! viewer's or editor's messages, a request for keyboard focus, an Escape
//! the surface kept from the window, and a failed load.

use ui_core::host::SurfaceEvent;

use super::*;
use crate::surface_slot::SurfaceSlot;

/// Which of the window's file surfaces an event came from.
#[derive(Clone, Debug)]
pub(super) enum SurfaceSource {
    /// A file's preview or viewer: HTML, PDF, audio, image or video.
    FileView(FileResourceKey),
    /// One of a file's CodeMirror surfaces.
    CodeMirror(FileResourceKey, CodeMirrorSurface),
    /// A file's drawing editor.
    Drawing(FileResourceKey),
}

impl SurfaceSource {
    fn resource(&self) -> &FileResourceKey {
        match self {
            Self::FileView(resource) | Self::CodeMirror(resource, _) | Self::Drawing(resource) => {
                resource
            }
        }
    }
}

impl ChroShell {
    /// A slot for `source` whose events reach this shell when they arrive.
    pub(super) fn surface_slot(&self, source: SurfaceSource) -> SurfaceSlot {
        let slot = SurfaceSlot::new();
        let shell = self.this.clone();
        let window = self.window_handle;
        slot.set_listener(move |event, cx| {
            let _ = cx.update_window(window, |_, window, cx| {
                shell.update(cx, |shell, cx| {
                    shell.apply_surface_event(&source, event, window, cx)
                })
            });
        });
        slot
    }

    /// The viewer slot of `resource`, made the first time it is asked for.
    pub(in crate::shell) fn file_view_slot(&self, resource: &FileResourceKey) -> SurfaceSlot {
        self.file_native_views
            .borrow_mut()
            .entry(resource.clone())
            .or_insert_with(|| self.surface_slot(SurfaceSource::FileView(resource.clone())))
            .clone()
    }

    fn apply_surface_event(
        &mut self,
        source: &SurfaceSource,
        event: &SurfaceEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SurfaceEvent::Message(message) => match source {
                SurfaceSource::FileView(resource) => {
                    self.apply_html_preview_message(resource.clone(), message.clone(), cx)
                }
                SurfaceSource::CodeMirror(resource, surface) => {
                    self.apply_codemirror_message(resource.clone(), *surface, message.clone(), cx)
                }
                SurfaceSource::Drawing(resource) => {
                    self.apply_drawing_message(resource.clone(), message, cx)
                }
            },
            SurfaceEvent::Focused => {
                let resource = source.resource();
                let tabs = self
                    .workspace
                    .layout
                    .tabs()
                    .into_iter()
                    .filter(|tab| match &tab.kind {
                        TabKind::File { path, task_run_id } => self
                            .file_resource(path, *task_run_id)
                            .is_some_and(|shown| &shown == resource),
                        _ => false,
                    })
                    .map(|tab| tab.id)
                    .collect();
                self.focus_surface_tabs(tabs, cx);
            }
            // The edge's side panel gives way to Escape from what it shows.
            SurfaceEvent::Escape => {
                if self.is_edge() && self.close_edge_side_panel(cx) {
                    self.focus.focus(window, cx);
                }
            }
            SurfaceEvent::Error(error) => {
                if self.is_edge() {
                    self.edge_panel_file_failed(source.resource(), error, cx);
                }
            }
            SurfaceEvent::Ready | SurfaceEvent::Url(_) => {}
        }
    }

    /// A surface in `tabs` took keyboard focus: their panes take focus, and
    /// text selected elsewhere in the window lets go.
    pub(super) fn focus_surface_tabs(&mut self, tabs: Vec<TabId>, cx: &mut Context<Self>) {
        if tabs.is_empty() {
            return;
        }
        self.document_selection.borrow_mut().clear();
        self.conversation_views.clear_selections();
        for tab in tabs {
            if let Some(pane) = self.workspace.layout.pane_of(tab) {
                self.focus_pane(pane, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use gpui::{div, px, IntoElement, Render};
    use ui_core::host::{Host, SurfaceKind, SurfaceSpec};

    use super::*;
    use crate::shell::test_host::{open_edge_window_with_surfaces, open_window_with_surfaces};

    /// Shows one slot over a host, as a file view shows its viewer.
    struct Shows {
        slot: SurfaceSlot,
        host: Rc<dyn Host>,
    }

    impl Render for Shows {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div().size(px(100.)).child(self.slot.element(
                SurfaceSpec {
                    kind: SurfaceKind::Html,
                    resource: "/preview".into(),
                    init_script: None,
                    scale: 1.0,
                    rotation_degrees: 0,
                },
                self.host.clone(),
                Rc::new(crate::shell::test_host::NoSurfaces),
            ))
        }
    }

    fn show(slot: SurfaceSlot, host: Rc<dyn Host>, cx: &mut gpui::VisualTestContext) {
        let window = cx.update(|_, cx| {
            cx.open_window(gpui::WindowOptions::default(), |_, cx| {
                cx.new(|_| Shows { slot, host })
            })
            .expect("a window opens")
        });
        cx.update(|_, cx| {
            cx.update_window(window.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .expect("the window draws")
        });
        cx.run_until_parked();
    }

    fn resource() -> FileResourceKey {
        FileResourceKey::new(
            backend_protocol::WorkspaceScope::Project(backend_protocol::ProjectId::from_uuid(
                uuid::Uuid::from_u128(1),
            )),
            "docs/scan.pdf",
        )
        .expect("a workspace path")
    }

    /// A viewer's message takes effect when the host reports it: no timer
    /// has to run (the test clock never moves), and it applies once.
    #[gpui::test]
    fn a_viewer_message_applies_when_it_arrives(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx, host) = open_window_with_surfaces(clock, cx);
        let cx = &mut window_cx;
        let resource = resource();
        let slot = cx.update(|_, cx| shell.read(cx).file_view_slot(&resource));
        show(slot, host.clone(), cx);
        let index = host.created_surfaces().len() - 1;

        host.report(
            index,
            SurfaceEvent::Message(r#"{"type":"chro:media-metadata","pages":3}"#.into()),
        );
        cx.run_until_parked();

        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert_eq!(
                shell.file_views.media_metadata.get(&resource),
                Some(&shell.text(T::FilePdfPages).replace("{count}", "3"))
            );
        });
    }

    /// Escape from a surface the edge's side panel shows closes the panel
    /// when it arrives.
    #[gpui::test]
    fn escape_from_a_panel_surface_closes_the_side_panel(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx, host) = open_edge_window_with_surfaces(clock, cx);
        let cx = &mut window_cx;
        let resource = resource();
        let slot = cx.update(|_, cx| {
            shell.update(cx, |shell, _| {
                shell.session_cards.side_panel.history =
                    Some(crate::shell::edge_side_panel::SidePanelHistory::opened(
                        None,
                        TaskId::from_uuid(uuid::Uuid::from_u128(5)),
                        crate::shell::edge_side_panel::SidePanelTarget::Changes {
                            run: backend_protocol::RunId::from_uuid(uuid::Uuid::from_u128(6)),
                            scope: server_contract::DiffScope::Session,
                        },
                    ));
                shell.file_view_slot(&resource)
            })
        });
        show(slot, host.clone(), cx);
        let index = host.created_surfaces().len() - 1;

        host.report(index, SurfaceEvent::Escape);
        cx.run_until_parked();

        cx.update(|_, cx| assert!(!shell.read(cx).session_cards.side_panel.is_open()));
    }
}
