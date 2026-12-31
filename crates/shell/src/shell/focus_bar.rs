//! The floating window borrows the originating tab's live composer.
use super::*;

pub(super) struct Bar {
    tab: TabId,
    focus: FocusHandle,
    escape: crate::edge::model::EscapePress,
    escape_armed: bool,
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
        let group = SharedString::from(format!("composer-camera-{tab}"));
        let (size, color) = if floating {
            (20., crate::prompt_input::focus_bar_secondary())
        } else {
            (18., p::muted())
        };
        div()
            .id(group.clone())
            .group(group.clone())
            .size(px(32.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .when(floating, |button| button.rounded(px(8.)))
            .when(!floating, |button| button.rounded_full())
            .cursor_pointer()
            .hover(|s| s.bg(p::hover()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |shell, event: &ClickEvent, window, cx| {
                shell.camera_clicked(tab, floating, event.modifiers().shift, window, cx);
            }))
            .when(floating, |button| {
                pill_tooltip(button, self.text(T::FocusCamera))
            })
            .when(!floating, |button| {
                button.tooltip_text(
                    cx,
                    self.text(T::FocusCamera),
                    ui_core::MOTION.tooltip_dense_delay,
                )
            })
            .child(
                gpui::svg()
                    .path("icons/edge/camera.svg")
                    .size(px(size))
                    .text_color(color)
                    .when(floating, |glyph| {
                        glyph.group_hover(group, |s| s.text_color(p::text()))
                    }),
            )
            .into_any_element()
    }

    /// The composer's camera opens the focus bar and its picker in one
    /// click; the pill's camera adds another capture.
    fn camera_clicked(
        &mut self,
        tab: TabId,
        floating: bool,
        full: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !floating {
            self.open_focus_bar(tab, window, cx);
        }
        self.capture_into_focus_bar(full, cx);
    }

    /// Starts a capture whose image lands in the open focus bar: the region
    /// picker, or the whole screen when `full`. The picker opens over the
    /// pill once the pill's window exists, so the composer's camera reaches
    /// the picker in one click.
    fn capture_into_focus_bar(&mut self, full: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.focus_tab() else {
            return;
        };
        if self.tab_on_remote_host(tab, cx) {
            self.focus_error(T::FocusRemote, cx);
            return;
        }
        let platform = self.edge_platform();
        let help = self.text(T::FocusPick);
        let shell = cx.weak_entity();
        // The pill's window opens in a deferred step, and activating it
        // queues a task that orders it front. The picker hides the pill, so
        // it starts from a task queued behind that one; a picker opened
        // inside this click would also re-enter the shell.
        cx.defer(move |cx| {
            cx.spawn(async move |cx| {
                cx.update(|cx| {
                    let Some(shell) = shell.upgrade() else {
                        return;
                    };
                    let Some(popup) = shell.read(cx).focus_bar.as_ref().and_then(|bar| bar.popup)
                    else {
                        return;
                    };
                    let weak = shell.downgrade();
                    let started = popup
                        .update(cx, |_, window, cx| {
                            platform.capture_attachment(weak, full, help, window, cx)
                        })
                        .and_then(|started| started);
                    if started.is_err() {
                        shell.update(cx, |shell, cx| shell.focus_error(T::FocusPermission, cx));
                    }
                })
            })
            .detach();
        });
    }

    fn open_focus_bar(&mut self, tab: TabId, window: &Window, cx: &mut Context<Self>) {
        if self.focus_bar.is_some() {
            return;
        }
        let main = window.window_handle();
        self.focus_bar = Some(Bar {
            tab,
            main,
            focus: cx.focus_handle(),
            escape: Default::default(),
            escape_armed: true,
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
            cx.on_focus_lost(window, |shell, window, cx| {
                if let Some(bar) = &shell.focus_bar {
                    bar.focus.focus(window, cx);
                }
            })
            .detach();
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
        self.composer_tools_menu = None;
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
                // The Chro mark returns with the mouse while another app may
                // be active; the main window must take the keyboard too.
                crate::activation::app(cx);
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
        // The press that cancelled the picker still belongs to it.
        bar.escape_armed = false;
        // The picker hid the pill and may have left another app active:
        // bring the pill back in front with its input focused.
        if let (Some(handle), Some(platform), Some(input)) = (
            bar.popup,
            self.edge_platform.clone(),
            self.composers.get(&tab).cloned(),
        ) {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    platform.show(window, true);
                    crate::activation::app(cx);
                    crate::activation::window(window);
                    window.focus(&input.read(cx).focus_handle(), cx);
                });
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

    pub fn sample_focus_escape(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bar) = &mut self.focus_bar else {
            return;
        };
        if !down {
            bar.escape_armed = true;
        }
        let eligible = bar.escape_armed && !bar.sending && !window.is_window_active();
        if bar.escape.sample(down, eligible) && !self.composers[&bar.tab].read(cx).is_composing() {
            self.handle_focus_escape(window, cx);
        }
    }

    fn handle_focus_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bar) = &mut self.focus_bar else {
            return;
        };
        let tab = bar.tab;
        if self.dictation.flow.phase != crate::dictation_flow::Phase::Idle {
            self.cancel_dictation(cx);
        } else if bar.choosing {
            bar.choosing = false;
        } else if self.runtime_menu.take().is_some() || self.composer_tools_menu.take().is_some() {
            window.focus(&self.composers[&tab].read(cx).focus_handle(), cx);
        } else if self.handle_composer_popover_key(tab, "escape", None, window, cx) {
            return;
        } else if self
            .focus_bar
            .as_mut()
            .and_then(|bar| bar.error.take())
            .is_none()
        {
            self.close_focus_bar(false, cx);
            return;
        }
        cx.notify();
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
        if event.keystroke.key.eq_ignore_ascii_case("escape") {
            if !event.is_held
                && self
                    .focus_bar
                    .as_mut()
                    .is_some_and(|bar| bar.escape_armed && bar.escape.key_down())
            {
                self.handle_focus_escape(window, cx);
            }
            window.prevent_default();
            cx.stop_propagation();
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
        let secondary = crate::prompt_input::focus_bar_secondary();
        let send_input = input.clone();
        let (name, detail) = self.runtime_pill_labels(tab, cx);
        let short = name.strip_prefix("Gemini ").unwrap_or(&name);
        let label = detail.map_or_else(|| short.to_owned(), |detail| format!("{short} ({detail})"));
        let logo = self
            .profile_for_tab(tab, cx)
            .and_then(|profile| agent_logo(Some(&profile.executor.to_string()), 16., secondary));
        let targets = self.focus_targets(tab, cx);
        let chosen = targets
            .iter()
            .position(|(project, _)| *project == bar.project)
            .unwrap_or(0);
        let target = targets[chosen].1.clone();
        let picker = |id: &'static str| {
            div()
                .id(id)
                .flex_none()
                .flex()
                .items_center()
                .h(px(30.))
                .px(px(6.))
                .rounded(px(7.))
                .text_size(px(14.5))
                .text_color(secondary)
                .cursor_pointer()
                .hover(|s| s.bg(p::hover()).text_color(p::text()))
        };
        let chevron = |gap: f32| {
            div()
                .ml(px(gap))
                .child(icon("chevron-down", 15., secondary))
        };
        let mark = div()
            .id("focus-return")
            .flex_none()
            .mr(px(15.))
            .cursor_pointer()
            .hover(|s| s.opacity(0.7))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|shell, _, _, cx| shell.close_focus_bar(false, cx)))
            .child(crate::icons::chro_symbol(25.));
        let mark = pill_tooltip(mark, self.text(T::FocusReturn));
        let row = div()
            .flex()
            .items_center()
            .h(px(62.))
            .pl(px(16.))
            .pr(px(17.))
            .child(mark)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .mt(px(-2.))
                    .overflow_hidden()
                    .child(input),
            )
            .child(
                picker("focus-model")
                    .mr(px(2.))
                    .children(logo.map(|logo| div().mr(px(7.)).child(logo)))
                    .child(div().max_w(px(148.)).truncate().child(label))
                    .child(chevron(6.))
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
                    .mr(px(8.))
                    .child(div().max_w(px(132.)).truncate().child(target))
                    .child(chevron(7.))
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
            .children(self.focus_microphone(tab, cx))
            .child(
                div()
                    .id("focus-send")
                    .flex_none()
                    .ml(px(10.))
                    .size(px(32.))
                    .rounded(px(7.))
                    .bg(look::send_background())
                    .shadow(look::send_shadows())
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(icon("arrow-up", 17., look::send_arrow()))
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
                    .child(
                        div()
                            .size_full()
                            .rounded(px(8.))
                            .overflow_hidden()
                            .bg(p::hover())
                            .child(
                                crate::user_images::user_img(item.preview.0.clone())
                                    .size_full()
                                    .object_fit(ObjectFit::Cover),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(look::thumb_border()),
                    )
                    .child(
                        div()
                            .id("remove")
                            .absolute()
                            .right(px(-6.))
                            .top(px(-6.))
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(p::text())
                            .shadow(look::remove_shadows())
                            .opacity(0.)
                            .group_hover("focus-image", |s| s.opacity(1.))
                            .cursor_pointer()
                            .child(icon("x", 10., look::remove_glyph()))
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
            .border_color(look::pill_border())
            .shadow(look::pill_shadows())
            .bg(look::pill_background())
            .when(!previews.is_empty(), |pill| {
                pill.child(
                    div()
                        .id("focus-images")
                        .flex()
                        .gap(px(8.))
                        .pt(px(12.))
                        .pl(px(56.))
                        .pr(px(16.))
                        .overflow_x_scroll()
                        .children(previews),
                )
            })
            .child(row);
        if bar.choosing {
            pill = pill.child(
                look::menu(div().id("focus-destinations"))
                    .absolute()
                    .bottom(relative(1.))
                    .mb(px(8.))
                    .right(px(88.))
                    .min_w(px(244.))
                    .children(targets.into_iter().enumerate().map(|(i, (project, name))| {
                        div()
                            .id(("destination", i))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .h(px(30.))
                            .px(px(8.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(p::hover()))
                            .child(div().size(px(14.)).flex_none().when(i == chosen, |slot| {
                                slot.child(icon("check", 14., p::text()))
                            }))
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
                look::menu(div().id("focus-error"))
                    .absolute()
                    .bottom(relative(1.))
                    .mb(px(8.))
                    .left(px(16.))
                    .max_w(px(560.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .py(px(8.))
                    .pl(px(12.))
                    .pr(px(8.))
                    .child(div().flex_1().min_w_0().child(error))
                    .child(
                        div()
                            .id("focus-error-dismiss")
                            .flex_none()
                            .size(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .hover(|s| s.bg(p::hover()))
                            .child(icon("x", 12., secondary))
                            .on_click(cx.listener(|shell, _, _, cx| {
                                if let Some(bar) = &mut shell.focus_bar {
                                    bar.error = None;
                                    cx.notify();
                                }
                            })),
                    ),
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
            .items_center()
            .justify_end()
            .px(px(look::WINDOW_INSET_X))
            .pb(px(look::WINDOW_INSET_BOTTOM))
            .track_focus(&bar.focus)
            .capture_key_up(cx.listener(|shell, event: &gpui::KeyUpEvent, _, _| {
                if event.keystroke.key.eq_ignore_ascii_case("escape") {
                    if let Some(bar) = &mut shell.focus_bar {
                        bar.escape.key_up();
                    }
                }
            }))
            .capture_key_down(cx.listener(Self::focus_key))
            .child(
                div()
                    .w_full()
                    .max_w(px(look::PILL_WIDTH))
                    .flex()
                    .flex_col()
                    .children(self.dictation_notice(tab, cx))
                    .children(self.dictation_controls(tab, cx))
                    .child(pill),
            )
            .into_any_element()
    }

    /// The pill's microphone: the composer's dictation toggle, drawn at the
    /// pill's icon size.
    fn focus_microphone(&self, tab: TabId, cx: &mut Context<Self>) -> Option<AnyElement> {
        let secondary = crate::prompt_input::focus_bar_secondary();
        let label = format!("{} ⇧⌘D", self.voice_text("Dictate", "音声入力"));
        self.voice_supported().then(|| {
            self.laid_out_for(
                vec![format!("dictation.start:{tab}")],
                pill_tooltip(
                    div().id(SharedString::from(format!("dictation-mic-{tab}"))),
                    label,
                )
                .group("focus-mic")
                .flex_none()
                .ml(px(2.))
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .cursor_pointer()
                .hover(|s| s.bg(p::hover()))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |shell, _, _, cx| shell.toggle_dictation(tab, cx)))
                .child(
                    icon("mic", 18., secondary)
                        .group_hover("focus-mic", |s| s.text_color(p::text())),
                )
                .into_any_element(),
            )
        })
    }
}

/// A label over a pill control. The pill is a window of its own, which the
/// shell's shared tooltip, drawn in the hidden main window, never reaches.
struct PillTooltip(SharedString);

impl Render for PillTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let geometry = ui_core::TOOLTIP_GEOMETRY;
        div()
            .font(p::ui_font())
            .px(px(geometry.padding_x))
            .py(px(geometry.padding_y))
            .rounded(px(geometry.radius))
            .border_1()
            .border_color(p::alpha(0xffffff, 0.2))
            .bg(p::alpha(0x000000, 0.85))
            .text_size(px(geometry.font_size))
            .line_height(px(geometry.line_height))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(p::hex(0xffffff))
            .whitespace_nowrap()
            .child(self.0.clone())
    }
}

fn pill_tooltip<E: StatefulInteractiveElement>(element: E, text: impl Into<SharedString>) -> E {
    let text = text.into();
    element.tooltip(move |_, cx| cx.new(|_| PillTooltip(text.clone())).into())
}

/// The focus bar's look, from the approved design: one hairline, a soft
/// two-layer shadow and an opaque vertical gradient, so the screen behind
/// never shows through the text.
mod look {
    use gpui::{
        linear_color_stop, linear_gradient, point, px, Background, BoxShadow, Rgba, Stateful,
        Styled as _,
    };

    use crate::palette as p;

    /// The pill's width once the window leaves room for its shadow.
    pub const PILL_WIDTH: f32 = 860.;
    /// Room around the pill for its shadow, inside the window.
    pub const WINDOW_INSET_X: f32 = 40.;
    pub const WINDOW_INSET_BOTTOM: f32 = 44.;

    fn shadow(color: Rgba, y: f32, blur: f32) -> BoxShadow {
        BoxShadow {
            color: color.into(),
            offset: point(px(0.), px(y)),
            blur_radius: px(blur),
            spread_radius: px(0.),
            inset: false,
        }
    }

    /// A one-pixel highlight along the top edge, which gives a dark surface
    /// its definition.
    fn top_edge(alpha: f32) -> BoxShadow {
        BoxShadow {
            inset: true,
            ..shadow(p::alpha(0xffffff, alpha), 1., 0.)
        }
    }

    fn black(alpha: f32) -> Rgba {
        p::alpha(0x000000, alpha)
    }

    fn vertical(top: u32, bottom: u32) -> Background {
        linear_gradient(
            180.,
            linear_color_stop(p::hex(top), 0.),
            linear_color_stop(p::hex(bottom), 1.),
        )
    }

    pub fn pill_background() -> Background {
        if p::is_dark() {
            vertical(0x2e2f35, 0x24252a)
        } else {
            vertical(0xffffff, 0xf2f3f3)
        }
    }

    pub fn pill_border() -> Rgba {
        if p::is_dark() {
            p::alpha(0xffffff, 0.09)
        } else {
            black(0.11)
        }
    }

    /// GPUI paints shadows in order, so the widest comes first.
    pub fn pill_shadows() -> Vec<BoxShadow> {
        if p::is_dark() {
            vec![
                shadow(black(0.45), 12., 36.),
                shadow(black(0.35), 1., 2.),
                top_edge(0.06),
            ]
        } else {
            vec![shadow(black(0.10), 10., 32.), shadow(black(0.05), 1., 2.)]
        }
    }

    /// A card that floats over the pill: the destination menu and errors.
    pub fn menu(element: Stateful<gpui::Div>) -> Stateful<gpui::Div> {
        let element = element
            .p(px(4.))
            .rounded(px(10.))
            .border_1()
            .border_color(pill_border())
            .text_size(px(13.))
            .text_color(p::text());
        if p::is_dark() {
            element
                .bg(p::hex(0x2a2b31))
                .shadow(vec![shadow(black(0.5), 10., 28.), top_edge(0.06)])
        } else {
            element.bg(p::hex(0xffffff)).shadow(vec![
                shadow(black(0.12), 8., 24.),
                shadow(black(0.08), 1., 2.),
            ])
        }
    }

    pub fn send_background() -> Background {
        if p::is_dark() {
            vertical(0x5bb1ee, 0x3d9be0)
        } else {
            vertical(0x1b7acb, 0x0b63ae)
        }
    }

    pub fn send_shadows() -> Vec<BoxShadow> {
        if p::is_dark() {
            vec![shadow(black(0.4), 1., 2.), top_edge(0.18)]
        } else {
            vec![shadow(black(0.08), 2., 6.), shadow(black(0.14), 1., 2.)]
        }
    }

    pub fn send_arrow() -> Rgba {
        p::hex(if p::is_dark() { 0x0b1619 } else { 0xffffff })
    }

    pub fn thumb_border() -> Rgba {
        if p::is_dark() {
            p::alpha(0xffffff, 0.12)
        } else {
            black(0.10)
        }
    }

    pub fn remove_shadows() -> Vec<BoxShadow> {
        vec![shadow(black(0.2), 1., 2.)]
    }

    pub fn remove_glyph() -> Rgba {
        p::hex(if p::is_dark() { 0x1c1d21 } else { 0xffffff })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_host::{open_fixture_project, open_window, TestEdgePlatform};
    use std::cell::RefCell;

    /// A window system whose focus bar opens a real window and whose region
    /// picker records each request instead of opening.
    #[derive(Default)]
    struct Recording {
        edge: TestEdgePlatform,
        captures: RefCell<Vec<(bool, AnyWindowHandle)>>,
        shown: RefCell<Vec<AnyWindowHandle>>,
    }

    struct TestBar(Entity<ChroShell>);
    impl Render for TestBar {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.0.update(cx, |shell, cx| shell.render_focus_bar(cx))
        }
    }

    impl EdgePlatform for Recording {
        fn open_focus_bar(
            &self,
            shell: Entity<ChroShell>,
            _: &Window,
            cx: &mut App,
        ) -> anyhow::Result<()> {
            cx.open_window(gpui::WindowOptions::default(), |window, cx| {
                shell.update(cx, |shell, cx| shell.mount_focus_bar(window, cx));
                cx.new(|cx| {
                    cx.observe(&shell, |_, _, cx| cx.notify()).detach();
                    TestBar(shell)
                })
            })?;
            Ok(())
        }
        fn restore_main(&self, window: &Window) {
            self.edge.restore_main(window)
        }
        fn capture_attachment(
            &self,
            _: WeakEntity<ChroShell>,
            full: bool,
            _: &'static str,
            window: &Window,
            _: &mut App,
        ) -> anyhow::Result<()> {
            self.captures
                .borrow_mut()
                .push((full, window.window_handle()));
            Ok(())
        }
        fn window(&self) -> Option<gpui::WindowHandle<ChroShell>> {
            self.edge.window()
        }
        fn show(&self, window: &Window, visible: bool) {
            if visible {
                self.shown.borrow_mut().push(window.window_handle());
            }
        }
        fn dock(
            &self,
            window: &Window,
            side: crate::edge::model::Side,
            capture: bool,
            panel_open: bool,
        ) -> Option<(f32, f32)> {
            self.edge.dock(window, side, capture, panel_open)
        }
        fn set_layer(&self, window: &Window, layer: crate::edge::model::Layer) {
            self.edge.set_layer(window, layer)
        }
        fn take_pointer(&self, window: &Window, take: bool) {
            self.edge.take_pointer(window, take)
        }
        fn text_entry(&self, window: &Window, typing: bool, open: bool) {
            self.edge.text_entry(window, typing, open)
        }
        fn drop_side(&self, window: &Window) -> crate::edge::model::Side {
            self.edge.drop_side(window)
        }
        fn local_cursor(&self, window: &Window, global: (f32, f32)) -> Option<(f32, f32)> {
            self.edge.local_cursor(window, global)
        }
        fn input(&self) -> Option<futures::stream::BoxStream<'static, crate::edge::model::Sample>> {
            self.edge.input()
        }
        fn play_sound(&self, name: &str) {
            self.edge.play_sound(name)
        }
        fn main_in_front(&self) -> bool {
            self.edge.main_in_front()
        }
        fn open_capture(
            &self,
            shell: WeakEntity<ChroShell>,
            target: crate::edge::model::Target,
            help: &'static str,
            window: &Window,
            cx: &mut App,
        ) -> anyhow::Result<()> {
            self.edge.open_capture(shell, target, help, window, cx)
        }
        fn capture_listening(&self, cx: &App) -> bool {
            self.edge.capture_listening(cx)
        }
        fn capture_gesture(&self, gesture: crate::edge::option_tap::OptionGesture, cx: &mut App) {
            self.edge.capture_gesture(gesture, cx)
        }
        #[cfg(feature = "edge-parity")]
        fn parity_config(&self) -> Option<crate::edge::probe::Config> {
            self.edge.parity_config()
        }
        #[cfg(feature = "edge-parity")]
        fn write_parity_geometry(&self, report: &serde_json::Value) {
            self.edge.write_parity_geometry(report)
        }
    }

    fn open_pill(cx: &mut gpui::TestAppContext) -> (Entity<ChroShell>, gpui::VisualTestContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut main) = open_window(clock, Default::default(), cx);
        open_fixture_project(&shell, &mut main);
        main.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.edge_platform = Some(Rc::new(Recording::default()));
                let tab = shell.active_surface_tab().unwrap().id;
                shell.open_focus_bar(tab, window, cx);
            })
        });
        main.run_until_parked();
        let popup = shell.read_with(&main, |shell, _| {
            shell.focus_bar.as_ref().unwrap().popup.unwrap()
        });
        (shell, gpui::VisualTestContext::from_window(popup, cx))
    }

    #[gpui::test]
    fn inactive_pill_escape_closes_tools_then_the_pill(cx: &mut gpui::TestAppContext) {
        let (shell, mut pill) = open_pill(cx);
        pill.deactivate_window();
        pill.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                assert!(!window.is_window_active());
                shell.composer_tools_menu = shell.focus_tab();
                shell.sample_focus_escape(true, window, cx);
                shell.sample_focus_escape(true, window, cx);
                assert!(shell.composer_tools_menu.is_none());
                assert!(shell.focus_bar.is_some());
                shell.sample_focus_escape(false, window, cx);
                shell.sample_focus_escape(true, window, cx);
                assert!(shell.focus_bar.is_none());
            })
        });
    }

    #[gpui::test]
    fn focus_bar_escape_survives_blur_and_capture_release(cx: &mut gpui::TestAppContext) {
        let (shell, mut pill) = open_pill(cx);
        pill.deactivate_window();
        pill.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.focus_capture_result(Ok(None), cx);
                shell.sample_focus_escape(true, window, cx);
                shell.sample_focus_escape(true, window, cx);
                assert!(!shell.focus_bar.as_ref().unwrap().escape_armed);
            })
        });
        pill.run_until_parked();
        pill.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.sample_focus_escape(false, window, cx);
                window.blur(cx);
                let bar = shell.focus_bar.as_mut().unwrap();
                bar.choosing = true;
                bar.error = Some("test");
                cx.notify();
            })
        });
        pill.run_until_parked();
        pill.update(|window, cx| {
            assert!(shell
                .read(cx)
                .focus_bar
                .as_ref()
                .unwrap()
                .focus
                .is_focused(window));
        });
        for step in 0..3 {
            pill.simulate_keystrokes("escape");
            shell.read_with(&pill, |shell, _| match step {
                0 => {
                    let bar = shell.focus_bar.as_ref().unwrap();
                    assert!(!bar.choosing && bar.error.is_some());
                }
                1 => assert!(shell.focus_bar.as_ref().unwrap().error.is_none()),
                _ => assert!(shell.focus_bar.is_none()),
            });
            if step < 2 {
                pill.update(|window, cx| {
                    window.dispatch_event(
                        gpui::PlatformInput::KeyUp(gpui::KeyUpEvent {
                            keystroke: Keystroke::parse("escape").unwrap(),
                        }),
                        cx,
                    );
                });
            }
        }
    }

    #[gpui::test]
    fn the_composer_camera_opens_the_picker_over_the_pill_in_one_click(
        cx: &mut gpui::TestAppContext,
    ) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window) = open_window(clock, Default::default(), cx);
        open_fixture_project(&shell, &mut window);
        let platform = Rc::new(Recording::default());
        let tab = window.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.edge_platform = Some(platform.clone());
                let tab = shell.active_surface_tab().unwrap().id;
                shell.camera_clicked(tab, false, true, window, cx);
                tab
            })
        });
        window.run_until_parked();
        let popup = shell.read_with(&window, |shell, _| {
            shell.focus_bar.as_ref().and_then(|bar| bar.popup)
        });
        let popup = popup.expect("the pill's window is open");
        assert_eq!(
            *platform.captures.borrow(),
            vec![(true, popup)],
            "one click starts a full-screen capture over the pill"
        );

        // Cancelling the picker lands on the empty pill, in front and typing.
        shell.update(&mut window, |shell, cx| {
            shell.focus_capture_result(Ok(None), cx)
        });
        window.run_until_parked();
        assert_eq!(*platform.shown.borrow(), vec![popup]);
        let input = shell.read_with(&window, |shell, _| shell.composers[&tab].clone());
        let focused = popup
            .update(&mut window, |_, window, cx| {
                input.read(cx).focus_handle().is_focused(window)
            })
            .unwrap();
        assert!(focused, "the pill's input takes the keyboard again");
        shell.read_with(&window, |shell, cx| {
            assert_eq!(shell.focus_tab(), Some(tab));
            assert!(shell.image_uploads.get(&tab).is_none_or(Vec::is_empty));
            assert!(input.read(cx).content().is_empty());
        });

        // The pill's own camera adds a region capture.
        window.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.camera_clicked(tab, true, false, window, cx)
            })
        });
        window.run_until_parked();
        assert_eq!(
            *platform.captures.borrow(),
            vec![(true, popup), (false, popup)]
        );
    }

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
