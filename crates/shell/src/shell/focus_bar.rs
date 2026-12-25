//! The floating window borrows the originating tab's live composer.
use super::*;

pub(super) struct Bar {
    tab: TabId,
    main: AnyWindowHandle,
    popup: Option<AnyWindowHandle>,
    project: Option<Option<String>>,
    choosing: bool,
    sending: bool,
    error: Option<&'static str>,
}

impl ChroShell {
    pub(super) fn focus_tab(&self) -> Option<TabId> {
        self.focus_bar.as_ref().map(|bar| bar.tab)
    }

    pub(super) fn focus_new_project(&self) -> Option<Option<String>> {
        self.focus_bar.as_ref()?.project.clone()
    }

    pub(super) fn camera_button(
        &self,
        tab: TabId,
        floating: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(SharedString::from(format!("composer-camera-{tab}")))
            .size(px(32.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .hover(|s| s.bg(p::hover()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |shell, event: &ClickEvent, window, cx| {
                if floating {
                    let platform = shell.edge_platform();
                    if shell.tab_on_remote_host(tab, cx)
                        || platform
                            .capture_attachment(
                                cx.weak_entity(),
                                event.modifiers().shift,
                                shell.text(T::FocusPick),
                                window,
                                cx,
                            )
                            .is_err()
                    {
                        shell.focus_error(T::FocusPermission, cx);
                    }
                } else {
                    shell.open_focus_bar(tab, window, cx);
                }
            }))
            .tooltip_text(
                cx,
                self.text(if floating {
                    T::FocusPick
                } else {
                    T::FocusCamera
                }),
                ui_core::MOTION.tooltip_dense_delay,
            )
            .child(
                gpui::svg()
                    .path("icons/edge/camera.svg")
                    .size(px(if floating { 20. } else { 18. }))
                    .text_color(p::muted()),
            )
            .into_any_element()
    }

    fn open_focus_bar(&mut self, tab: TabId, window: &Window, cx: &mut Context<Self>) {
        if self.focus_bar.is_some() {
            return;
        }
        let main = window.window_handle();
        self.focus_bar = Some(Bar {
            tab,
            main,
            popup: None,
            project: None,
            choosing: false,
            sending: false,
            error: None,
        });
        self.notify_region(regions::Region::Composer(tab), cx);
        let hint = self.text(T::FocusHint);
        self.composers[&tab].update(cx, |input, cx| input.set_focus_bar(true, hint, cx));
        let platform = self.edge_platform();
        let shell = cx.entity();
        cx.defer(move |cx| {
            if main
                .update(cx, |_, window, cx| {
                    platform.open_focus_bar(shell.clone(), window, cx)
                })
                .and_then(|r| r)
                .is_err()
            {
                shell.update(cx, |shell, cx| shell.close_focus_bar(false, cx));
            }
        });
        cx.notify();
    }

    pub fn mount_focus_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(bar) = &mut self.focus_bar {
            bar.popup = Some(window.window_handle());
            window.focus(&self.composers[&bar.tab].read(cx).focus_handle(), cx);
        }
    }

    pub fn close_focus_bar(&mut self, sent: bool, cx: &mut Context<Self>) {
        if !sent && self.focus_bar.as_ref().is_some_and(|bar| bar.sending) {
            return;
        }
        let Some(bar) = self.focus_bar.take() else {
            return;
        };
        self.runtime_menu = None;
        self.composer_popovers.remove(&bar.tab);
        self.notify_region(regions::Region::Composer(bar.tab), cx);
        let input = self.composers.get(&bar.tab).cloned();
        let hint = self.text(T::InputPlaceholder);
        let platform = self.edge_platform();
        cx.defer(move |cx| {
            if let Some(popup) = bar.popup {
                let _ = popup.update(cx, |_, window, _| window.remove_window());
            }
            let _ = bar.main.update(cx, |_, window, cx| {
                platform.restore_main(window);
                if let Some(input) = input {
                    input.update(cx, |input, cx| {
                        input.set_focus_bar(false, hint, cx);
                        window.focus(&input.focus_handle(), cx);
                    });
                }
                window.refresh();
            });
        });
        if sent {
            self.show_toast(self.text(T::FocusSent).into(), false, cx);
        }
        cx.notify();
    }

    pub(super) fn focus_error(&mut self, key: T, cx: &mut Context<Self>) {
        let message = self.text(key);
        if let Some(bar) = &mut self.focus_bar {
            bar.error = Some(message);
            bar.sending = false;
            cx.notify();
        }
    }

    pub fn focus_capture_result(
        &mut self,
        result: Result<Option<Vec<u8>>, ()>,
        cx: &mut Context<Self>,
    ) {
        let Some(bar) = &mut self.focus_bar else {
            return;
        };
        let tab = bar.tab;
        bar.error = None;
        if let Some(handle) = bar.popup {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| crate::activation::window(window));
            });
        }
        match result {
            Ok(Some(bytes)) => {
                self.attach_pasted_files(
                    tab,
                    vec![ui_core::host::Blob {
                        name: format!("{}.png", Uuid::new_v4()),
                        mime: "image/png".into(),
                        bytes,
                    }],
                    cx,
                );
            }
            Ok(None) => (),
            Err(()) => self.focus_error(T::FocusPermission, cx),
        }
        cx.notify();
    }

    pub(super) fn send_focus_new(
        &mut self,
        tab: TabId,
        project: Option<String>,
        draft: StoredPromptDraft,
        items: &[ImageUploadItem],
        cx: &mut Context<Self>,
    ) {
        if draft.is_empty() || self.focus_bar.as_ref().is_none_or(|bar| bar.sending) {
            return;
        }
        let images = items
            .iter()
            .filter_map(|item| match &item.status {
                ImageUploadStatus::Uploaded(image) => {
                    Some((item.name.clone(), image.file_path.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let ids = items
            .iter()
            .filter_map(|item| match &item.status {
                ImageUploadStatus::Uploaded(image) => Some(image.id),
                _ => None,
            })
            .collect::<Vec<_>>();
        let (Some(prepared), Some(backend), Some(profile)) = (
            draft.prepare_with_images(&images),
            self.backend(),
            self.profile_for_tab(tab, cx).cloned(),
        ) else {
            self.focus_error(T::FocusError, cx);
            return;
        };
        self.focus_bar.as_mut().unwrap().sending = true;
        let input = self.composers[&tab].clone();
        cx.defer(move |cx| input.update(cx, |input, cx| input.set_disabled(true, cx)));
        cx.notify();
        cx.spawn(async move |shell, cx| {
            let result = crate::edge::send::start_new(
                &backend,
                project,
                profile,
                prepared,
                (!ids.is_empty()).then_some(ids),
            )
            .await;
            let _ = shell.update(cx, |shell, cx| {
                if let Some(input) = shell.composers.get(&tab) {
                    input.update(cx, |input, cx| input.set_disabled(false, cx));
                }
                if result.is_ok() {
                    shell.clear_sent_composer(tab, cx);
                } else {
                    shell.focus_error(T::FocusError, cx);
                }
            });
        })
        .detach();
    }

    fn focus_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.focus_tab() else { return };
        if self.focus_bar.as_ref().is_some_and(|bar| bar.sending) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if self.composers[&tab].read(cx).is_composing() {
            return;
        }
        if self.runtime_menu.is_some() {
            self.on_key_down(event, window, cx);
            if self.runtime_menu.is_none() {
                window.focus(&self.composers[&tab].read(cx).focus_handle(), cx);
            }
            return;
        }
        if self.handle_dictation_key(event, window, cx) {
            return;
        }
        let key = event.keystroke.key.as_str();
        if self.handle_composer_popover_key(tab, key, None, window, cx) {
            window.prevent_default();
            cx.stop_propagation();
        } else if key == "escape" {
            if let Some(bar) = &mut self.focus_bar {
                if bar.choosing {
                    bar.choosing = false;
                    cx.notify();
                } else if !bar.sending {
                    self.close_focus_bar(false, cx);
                }
            }
            window.prevent_default();
            cx.stop_propagation();
        }
    }

    fn focus_targets(&self, tab: TabId, cx: &App) -> Vec<(Option<Option<String>>, String)> {
        let mut targets = Vec::new();
        let current = self.composer_project_context(tab, cx).0;
        let new = self.text(T::FocusNew);
        let general = self.text(T::FocusGeneral);
        let project = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .find(|p| Some(p.id) == current && !p.is_general);
        let session = self.task_id_for_tab(tab).is_some();
        if session {
            targets.push((None, self.text(T::FocusThis).to_owned()));
        }
        if let Some(p) = project {
            targets.push((
                session.then(|| Some(p.id.to_string())),
                format!("{new} · {}", p.name),
            ));
        }
        targets.push((
            (session || project.is_some()).then_some(None),
            format!("{new} · {general}"),
        ));
        targets
    }

    pub fn render_focus_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(bar) = &self.focus_bar else {
            return div().into_any_element();
        };
        let tab = bar.tab;
        let Some(input) = self.composers.get(&tab).cloned() else {
            return div().into_any_element();
        };
        let send_input = input.clone();
        let (name, detail) = self.runtime_pill_labels(tab, cx);
        let short = name.strip_prefix("Gemini ").unwrap_or(&name);
        let label = detail.map_or_else(|| short.to_owned(), |detail| format!("{short} ({detail})"));
        let logo = self
            .profile_for_tab(tab, cx)
            .and_then(|profile| agent_logo(Some(&profile.executor.to_string()), 16., p::muted()));
        let targets = self.focus_targets(tab, cx);
        let target = targets
            .iter()
            .find(|(project, _)| *project == bar.project)
            .unwrap_or(&targets[0])
            .1
            .clone();
        let picker = |id: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(5.))
                .px(px(6.))
                .h(px(32.))
                .rounded(px(7.))
                .text_size(px(14.))
                .text_color(p::muted())
                .cursor_pointer()
                .hover(|s| s.bg(p::hover()).text_color(p::text()))
        };
        let row = div()
            .flex()
            .items_center()
            .h(px(62.))
            .px(px(16.))
            .gap(px(2.))
            .child(div().mr(px(13.)).child(crate::icons::chro_symbol(25.)))
            .child(div().flex_1().min_w_0().overflow_hidden().child(input))
            .child(
                picker("focus-model")
                    .children(logo)
                    .child(div().max_w(px(148.)).truncate().child(label))
                    .child(icon("chevron-down", 12., p::muted()))
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.focus_bar.as_mut().unwrap().choosing = false;
                        shell.toggle_runtime_menu(tab, cx);
                        if let Some(menu) = shell.runtime_menu {
                            if let Some(item) =
                                shell.runtime_menu_items(menu, cx).into_iter().find(|i| {
                                    matches!(
                                        i,
                                        RuntimeMenuItem::Axis {
                                            view: RuntimeMenuView::Model,
                                            ..
                                        }
                                    )
                                })
                            {
                                shell.activate_runtime_menu_item(tab, item, window, cx);
                            }
                        }
                    })),
            )
            .child(
                picker("focus-target")
                    .child(div().max_w(px(132.)).truncate().child(target))
                    .child(icon("chevron-down", 12., p::muted()))
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.runtime_menu = None;
                        shell.composer_popovers.remove(&tab);
                        let bar = shell.focus_bar.as_mut().unwrap();
                        bar.choosing = !bar.choosing;
                        window.focus(&shell.composers[&tab].read(cx).focus_handle(), cx);
                        cx.notify();
                    })),
            )
            .child(self.camera_button(tab, true, cx))
            .children(self.dictation_microphone(tab, cx))
            .child(
                div()
                    .id("focus-send")
                    .ml(px(7.))
                    .size(px(32.))
                    .rounded(px(7.))
                    .bg(p::blue())
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(icon("arrow-up", 18., gpui::rgb(0xffffff)))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        let text = send_input.read(cx).content().to_owned();
                        shell.submit_tab_composer(tab, text, cx);
                    })),
            );
        let previews = self
            .image_uploads
            .get(&tab)
            .into_iter()
            .flatten()
            .map(|item| {
                let id = item.client_id;
                div()
                    .id(SharedString::from(id.to_string()))
                    .group("focus-image")
                    .relative()
                    .flex_none()
                    .w(px(64.))
                    .h(px(44.))
                    .rounded(px(7.))
                    .overflow_hidden()
                    .child(
                        crate::user_images::user_img(item.preview.0.clone())
                            .size_full()
                            .object_fit(ObjectFit::Cover),
                    )
                    .child(
                        div()
                            .id("remove")
                            .absolute()
                            .right(px(2.))
                            .top(px(2.))
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(p::card_bg())
                            .rounded_full()
                            .opacity(0.)
                            .group_hover("focus-image", |s| s.opacity(1.))
                            .cursor_pointer()
                            .child(icon("x", 11., p::text()))
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                shell.remove_image_upload(tab, id, cx)
                            })),
                    )
            })
            .collect::<Vec<_>>();
        let mut pill = div()
            .relative()
            .w_full()
            .rounded(px(20.))
            .border_1()
            .border_color(p::card_border())
            .shadow(p::floating_shadows(true))
            .bg(if p::is_dark() {
                p::alpha(0x292a30, 0.94)
            } else {
                p::alpha(0xfafafa, 0.97)
            })
            .when(!previews.is_empty(), |pill| {
                pill.child(
                    div()
                        .id("focus-images")
                        .flex()
                        .gap(px(8.))
                        .pt(px(12.))
                        .mx(px(56.))
                        .overflow_x_scroll()
                        .children(previews),
                )
            })
            .child(row);
        if bar.choosing {
            pill = pill.child(
                div()
                    .absolute()
                    .bottom(relative(1.))
                    .mb(px(8.))
                    .right(px(120.))
                    .p(px(5.))
                    .rounded(px(10.))
                    .bg(p::card_bg())
                    .shadow(p::floating_shadows(true))
                    .children(targets.into_iter().enumerate().map(|(i, (project, name))| {
                        div()
                            .id(("destination", i))
                            .px(px(10.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(p::hover()))
                            .child(name)
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                let bar = shell.focus_bar.as_mut().unwrap();
                                bar.project = project.clone();
                                bar.choosing = false;
                                cx.notify();
                            }))
                    })),
            );
        } else if self.runtime_menu.is_some() {
            pill = pill.children(self.runtime_menu_popover(tab, cx));
        } else if let Some(popover) = self.composer_popover(tab, cx) {
            pill = pill.child(popover);
        } else if let Some(error) = bar.error {
            pill = pill.child(
                div()
                    .absolute()
                    .bottom(relative(1.))
                    .mb(px(8.))
                    .p(px(8.))
                    .rounded(px(8.))
                    .bg(p::card_bg())
                    .child(error),
            );
        }
        div()
            .size_full()
            .capture_any_mouse_down(cx.listener(|shell, _, _, cx| {
                if shell.focus_bar.as_ref().is_some_and(|bar| bar.sending) {
                    cx.stop_propagation();
                }
            }))
            .font(p::ui_font())
            .text_color(p::text())
            .text_size(px(13.))
            .flex()
            .flex_col()
            .justify_end()
            .px(px(24.))
            .pb(px(32.))
            .capture_key_down(cx.listener(Self::focus_key))
            .children(self.dictation_notice(tab, cx))
            .children(self.dictation_controls(tab, cx))
            .child(pill)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_host::{open_fixture_project, open_window, TestEdgePlatform};

    #[gpui::test]
    fn dismiss_keeps_the_editor_and_all_attachments(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window) = open_window(clock, Default::default(), cx);
        open_fixture_project(&shell, &mut window);
        window.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.edge_platform = Some(Rc::new(TestEdgePlatform::default()));
                let tab = shell.active_surface_tab().unwrap().id;
                let input = shell.composers[&tab].clone();
                input.update(cx, |input, cx| input.set_content("確認", cx));
                shell.open_focus_bar(tab, window, cx);
                let targets = shell.focus_targets(tab, cx);
                assert_eq!(targets.len(), 2);
                assert_ne!(targets[0].0, targets[1].0);
                for byte in [1, 2] {
                    shell.focus_capture_result(Ok(Some(vec![byte])), cx);
                }
                shell.focus_capture_result(Ok(None), cx);
                assert_eq!(shell.focus_tab(), Some(tab));
                shell.close_focus_bar(false, cx);
                assert_eq!(shell.focus_tab(), None);
                assert_eq!(shell.composers[&tab], input);
                assert_eq!(input.read(cx).content(), "確認");
                assert_eq!(shell.image_uploads[&tab].len(), 2);
            });
        });
    }
}
