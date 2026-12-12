//! Annotation passes over an HTML preview: the overlay in the page reports
//! comments on elements, and the tray beside it holds them until the user
//! sends them to a session's composer.

use super::conversation::annotation_number;
use super::*;
use domain_rules::prompt_markup::{AnnotationViewport, PageAnnotation};

/// Session tabs in pane order, with the one the user was last in first: when
/// another pane sends content "to the session", that is the conversation meant.
pub(super) fn order_session_targets(tabs: Vec<TabId>, last_used: Option<TabId>) -> Vec<TabId> {
    let mut targets = tabs;
    if let Some(index) = last_used.and_then(|tab| targets.iter().position(|id| *id == tab)) {
        let tab = targets.remove(index);
        targets.insert(0, tab);
    }
    targets
}

impl ChroShell {
    /// The message mirroring the pass into the page: mode, pins to draw and
    /// localized labels.
    pub(super) fn sync_preview_annotations(&self, resource: &FileResourceKey) {
        let Some(native_view) = self.file_native_views.borrow().get(resource).cloned() else {
            return;
        };
        let state = self.file_views.annotations.get(resource);
        let message = serde_json::json!({
            "type": "chro:annotate-sync",
            "active": state.is_some_and(|state| state.active)
                && self.file_editor_preview.contains(resource),
            "pins": state.map_or(Vec::new(), |state| {
                state
                    .notes
                    .iter()
                    .map(|note| serde_json::json!({ "selector": note.selector }))
                    .collect()
            }),
            "labels": {
                "placeholder": self.text(T::AnnotationsOverlayPlaceholder),
                "add": self.text(T::AnnotationsOverlayAdd),
                "cancel": self.text(T::AnnotationsOverlayCancel),
                "hint": self.text(T::AnnotationsOverlayHint),
            },
        });
        let script = format!("window.postMessage({message}, '*');");
        native_view.command(ui_core::host::SurfaceCommand::Script(script));
    }

    pub(super) fn set_preview_annotating(
        &mut self,
        resource: FileResourceKey,
        active: bool,
        cx: &mut Context<Self>,
    ) {
        if active && !self.file_views.annotations.contains_key(&resource) {
            let target = self
                .session_targets()
                .first()
                .copied()
                .map(AnnotationTarget::Session)
                .unwrap_or(AnnotationTarget::NewSession);
            self.file_views.annotations.insert(
                resource.clone(),
                PreviewAnnotationsState {
                    target,
                    ..PreviewAnnotationsState::default()
                },
            );
        }
        if let Some(state) = self.file_views.annotations.get_mut(&resource) {
            state.active = active;
        }
        self.sync_preview_annotations(&resource);
        cx.notify();
    }

    pub(super) fn add_preview_annotation(
        &mut self,
        resource: FileResourceKey,
        note: PageAnnotation,
        viewport: Option<AnnotationViewport>,
        cx: &mut Context<Self>,
    ) {
        let state = self
            .file_views
            .annotations
            .entry(resource.clone())
            .or_default();
        state.add_note(note, viewport);
        self.sync_preview_annotations(&resource);
        cx.notify();
    }

    fn session_targets(&self) -> Vec<TabId> {
        let tabs = self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .filter(|tab| matches!(tab.kind, TabKind::Session { .. }))
            .map(|tab| tab.id)
            .collect();
        order_session_targets(tabs, self.last_used_composer_tab)
    }

    fn send_preview_annotations(
        &mut self,
        resource: FileResourceKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.file_views.annotations.get_mut(&resource) else {
            return;
        };
        let Some(page) = state.take_page(&resource.relative_path) else {
            return;
        };
        let target = state.target;
        let target = target.resolve(&self.session_targets());
        self.sync_preview_annotations(&resource);
        let tab_id = match target {
            Some(tab_id) => {
                let pane = self
                    .workspace
                    .layout
                    .leaves()
                    .into_iter()
                    .find(|leaf| leaf.tabs.iter().any(|tab| tab.id == tab_id))
                    .map(|leaf| leaf.id);
                if let Some(pane) = pane {
                    self.workspace.layout.activate_tab(pane, tab_id);
                }
                tab_id
            }
            None => {
                self.open_new_session_tab(cx);
                let Some(tab) = self.workspace.layout.active_tab() else {
                    return;
                };
                tab.id
            }
        };
        self.attach_annotations_to_composer(tab_id, page, window, cx);
    }

    pub(super) fn preview_annotate_toggle(
        &self,
        resource: &FileResourceKey,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = self
            .file_views
            .annotations
            .get(resource)
            .is_some_and(|state| state.active);
        let toggle_resource = resource.clone();
        div()
            .id("html-preview-annotate")
            .h(px(24.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .rounded(px(4.0))
            .cursor_pointer()
            .text_size(px(11.0))
            .text_color(if active { p::blue() } else { p::muted() })
            .when(active, |button| button.bg(p::primary_alpha(0.1)))
            .hover(|style| style.bg(p::card_bg()))
            .tooltip_text(
                cx,
                self.text(if active {
                    T::AnnotateExitTitle
                } else {
                    T::AnnotateToggleTitle
                }),
                ui_core::MOTION.tooltip_delay,
            )
            .on_click(cx.listener(move |shell, _event, _window, cx| {
                shell.set_preview_annotating(toggle_resource.clone(), !active, cx)
            }))
            .child(self.text(T::AnnotateToggle))
            .into_any_element()
    }

    /// The comments made so far and where to send them.
    pub(super) fn preview_annotation_tray(
        &self,
        resource: &FileResourceKey,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.file_views.annotations.get(resource)?;
        if !state.active && state.notes.is_empty() {
            return None;
        }
        let notes = state
            .notes
            .iter()
            .enumerate()
            .map(|(index, note)| {
                let remove_resource = resource.clone();
                div()
                    .id(SharedString::from(format!("annotation-note-{index}")))
                    .group("annotation-note")
                    .relative()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(p::card_border())
                    .px(px(10.0))
                    .py(px(8.0))
                    .child(
                        div()
                            .mb(px(2.0))
                            .pr(px(20.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(annotation_number(index).mt(px(0.0)))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(p::MONO_FONT)
                                    .text_size(px(11.0))
                                    .text_color(p::muted())
                                    .child(note.element.clone()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p::text())
                            .child(note.comment.clone()),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("annotation-remove-{index}")))
                            .absolute()
                            .top(px(4.0))
                            .right(px(4.0))
                            .size(px(20.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .invisible()
                            .group_hover("annotation-note", |style| style.visible())
                            .hover(|style| style.bg(p::hover()))
                            .tooltip_text(
                                cx,
                                self.text(T::AnnotationsRemove),
                                ui_core::MOTION.tooltip_delay,
                            )
                            .on_click(cx.listener(move |shell, _event, _window, cx| {
                                if let Some(state) =
                                    shell.file_views.annotations.get_mut(&remove_resource)
                                {
                                    state.notes.remove(index);
                                }
                                shell.sync_preview_annotations(&remove_resource);
                                cx.notify();
                            }))
                            .child(icon("x", 12.0, p::muted())),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let target_row = |id: SharedString, label: String, target: AnnotationTarget| {
            let selected = state.target == target;
            let target_resource = resource.clone();
            div()
                .id(id)
                .h(px(26.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .text_size(px(12.0))
                .text_color(if selected { p::text() } else { p::muted() })
                .when(selected, |row| row.bg(p::hover()))
                .hover(|style| style.bg(p::hover()))
                .on_click(cx.listener(move |shell, _event, _window, cx| {
                    if let Some(state) = shell.file_views.annotations.get_mut(&target_resource) {
                        state.target = target;
                    }
                    cx.notify();
                }))
                .child(div().min_w_0().truncate().child(label))
                .into_any_element()
        };
        let mut targets = self
            .session_targets()
            .into_iter()
            .filter_map(|tab_id| {
                let tabs = self.workspace.layout.tabs();
                let title = tabs.iter().find(|tab| tab.id == tab_id)?.title.clone();
                Some(target_row(
                    SharedString::from(format!("annotation-target-{tab_id}")),
                    title,
                    AnnotationTarget::Session(tab_id),
                ))
            })
            .collect::<Vec<_>>();
        targets.push(target_row(
            "annotation-target-new".into(),
            self.text(T::AnnotationsTargetNewSession).to_string(),
            AnnotationTarget::NewSession,
        ));
        let has_notes = !state.notes.is_empty();
        let clear_resource = resource.clone();
        let send_resource = resource.clone();
        Some(
            div()
                .w(px(288.0))
                .h_full()
                .flex_none()
                .flex()
                .flex_col()
                .border_l_1()
                .border_color(p::card_border())
                .bg(p::card_bg())
                .child(
                    div()
                        .px(px(12.0))
                        .pt(px(10.0))
                        .pb(px(4.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(p::text())
                                .child(self.text(T::AnnotationsTrayTitle)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.0))
                                .text_color(p::muted())
                                .child(state.notes.len().to_string()),
                        )
                        .when(has_notes, |row| {
                            row.child(
                                div()
                                    .id("annotation-clear")
                                    .h(px(24.0))
                                    .px(px(8.0))
                                    .flex()
                                    .items_center()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .text_color(p::muted())
                                    .hover(|style| style.bg(p::hover()))
                                    .on_click(cx.listener(move |shell, _event, _window, cx| {
                                        if let Some(state) =
                                            shell.file_views.annotations.get_mut(&clear_resource)
                                        {
                                            state.notes.clear();
                                        }
                                        shell.sync_preview_annotations(&clear_resource);
                                        cx.notify();
                                    }))
                                    .child(self.text(T::AnnotationsClear)),
                            )
                        }),
                )
                .child(
                    div()
                        .px(px(12.0))
                        .pb(px(8.0))
                        .text_size(px(11.5))
                        .text_color(p::muted())
                        .child(self.text(T::AnnotationsTrayHint)),
                )
                .child(
                    div()
                        .id("annotation-notes")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(8.0))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .when(!has_notes, |list| {
                            list.child(
                                div()
                                    .mx(px(4.0))
                                    .px(px(12.0))
                                    .py(px(12.0))
                                    .rounded(px(6.0))
                                    .border_1()
                                    .border_dashed()
                                    .border_color(p::card_border())
                                    .text_center()
                                    .text_size(px(12.0))
                                    .text_color(p::muted())
                                    .child(self.text(T::AnnotationsTrayEmpty)),
                            )
                        })
                        .children(notes),
                )
                .child(
                    div()
                        .flex_none()
                        .p(px(8.0))
                        .border_t_1()
                        .border_color(p::card_border())
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .px(px(8.0))
                                .pb(px(2.0))
                                .text_size(px(11.0))
                                .text_color(p::muted())
                                .child(self.text(T::AnnotationsTargetLabel)),
                        )
                        .children(targets)
                        .child(
                            div()
                                .id("annotation-send")
                                .mt(px(6.0))
                                .h(px(28.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(5.0))
                                .text_size(px(12.0))
                                .when(has_notes, |button| {
                                    button
                                        .cursor_pointer()
                                        .bg(p::blue())
                                        .text_color(gpui::rgb(0xffffff))
                                        .on_click(cx.listener(move |shell, _event, window, cx| {
                                            shell.send_preview_annotations(
                                                send_resource.clone(),
                                                window,
                                                cx,
                                            )
                                        }))
                                })
                                .when(!has_notes, |button| {
                                    button.bg(p::hover()).text_color(p::muted())
                                })
                                .child(self.text(T::AnnotationsAddToComposer)),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::order_session_targets;
    use ::workspace::TabId;

    #[test]
    fn the_session_last_used_comes_first() {
        let (a, b, c) = (TabId::new(), TabId::new(), TabId::new());
        assert_eq!(order_session_targets(vec![a, b, c], Some(b)), vec![b, a, c]);
        assert_eq!(order_session_targets(vec![a, b], None), vec![a, b]);
        assert_eq!(
            order_session_targets(vec![a, b], Some(c)),
            vec![a, b],
            "a closed tab keeps the pane order"
        );
    }
}
