//! The browser preview in the right pane: an address bar, one screen and a
//! status line. Older steps stay one click away (previous/next, or the step
//! list under the status line) instead of a permanent film strip.
use super::parts::{dot, icon_button, text_button};
use super::*;

/// What the status line says about the step on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Manual,
    Waiting {
        request: String,
    },
    Live,
    Done,
    /// An earlier step the user picked.
    Past,
}

impl Journal {
    pub(super) fn status(&self, index: usize, running: bool, approval: Option<&str>) -> Status {
        if index + 1 != self.steps.len() {
            return Status::Past;
        }
        match self.presence(index, running, approval) {
            Presence::Manual => Status::Manual,
            Presence::SignIn { request } => Status::Waiting { request },
            Presence::Live => Status::Live,
            Presence::SignedIn { .. } if running => Status::Live,
            Presence::SignedIn { .. } | Presence::Finished => Status::Done,
        }
    }
}

impl ChroShell {
    pub(in crate::shell) fn capture_history(&self, cx: &mut Context<Self>) -> AnyElement {
        let empty = || {
            div()
                .p(px(16.))
                .text_size(px(12.5))
                .text_color(p::quiet_text())
                .child(self.text(T::CaptureEmpty))
                .into_any_element()
        };
        let Some(tab) = self.active_surface_tab().map(|t| t.id) else {
            return empty();
        };
        let Some(task) = self.task_id_for_tab(tab) else {
            return empty();
        };
        let Some(j) = self.conversation_model.read(cx).journals.get(&task) else {
            return empty();
        };
        let Some(index) = j.position() else {
            return empty();
        };
        let running = self.session_turn_running(tab, task, cx);
        let approval = self.login_approval(tab, cx);
        let status = j.status(index, running, approval.as_deref());
        let step = &j.steps[index];
        let frame_step = j.card_frame(index);
        let screen = if status == Status::Manual {
            self.manual_screen()
        } else {
            self.capture_screen(tab, frame_step, true, cx)
        };
        div()
            .id(SharedString::from(format!("capture-panel-{task}")))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(8.))
            .pb(px(8.))
            .gap(px(8.))
            .child(self.address_bar(task, step, cx))
            .child(screen)
            .child(self.status_line(task, j, index, frame_step, status, cx))
            .when(j.steps.len() > 1 && !j.guard.paused, |panel| {
                panel.child(self.step_list(task, j, index, cx))
            })
            .into_any_element()
    }

    fn address_bar(&self, task: TaskId, step: &Step, cx: &Context<Self>) -> impl IntoElement {
        let page = step.page();
        let host = step.host().to_owned();
        let path = page[host.len()..].to_owned();
        let profile = step.identity();
        let wide = self.workspace.chrome.right_dock.width >= 420.;
        let url = step.url.clone();
        div()
            .h(px(36.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(11.))
            .pr(px(4.))
            .border_1()
            .border_color(p::card_border())
            .rounded(px(8.))
            .bg(p::card_bg())
            .text_size(px(13.))
            .child(icon("link", 13., p::quiet_text()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(p::quiet_text())
                    .child(StyledText::new(format!("{host}{path}")).with_highlights([(
                        0..host.len(),
                        gpui::HighlightStyle {
                            color: Some(p::text().into()),
                            ..Default::default()
                        },
                    )])),
            )
            // A narrow pane keeps the room for the address.
            .when(!profile.is_empty() && wide, |bar| {
                bar.child(
                    div()
                        .flex_none()
                        .max_w(relative(0.4))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .text_size(px(12.))
                        .text_color(p::quiet_text())
                        .child(icon("server", 12., p::quiet_text()))
                        .child(div().truncate().child(profile)),
                )
            })
            .when(!url.is_empty(), |bar| {
                bar.child(
                    icon_button("external-link")
                        .id(SharedString::from(format!("capture-address-open-{task}")))
                        .tooltip_text(
                            cx,
                            self.text(T::BrowserOpenInSystem),
                            ui_core::MOTION.tooltip_delay,
                        )
                        .on_click(
                            cx.listener(move |shell, _, _, cx| shell.open_external_url(&url, cx)),
                        ),
                )
            })
            .child(
                icon_button("x")
                    .id(SharedString::from(format!("capture-address-close-{task}")))
                    .tooltip_text(
                        cx,
                        self.text(T::CaptureCloseSide),
                        ui_core::MOTION.tooltip_delay,
                    )
                    .on_click(cx.listener(|shell, _, _, cx| shell.close_captures(cx))),
            )
    }

    /// Manual control keeps no screen at all, not even the last one.
    fn manual_screen(&self) -> Div {
        let mut screen = div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .px(px(48.))
            .text_size(px(13.))
            .line_height(px(20.))
            .text_color(p::muted())
            .text_center()
            .child(icon("eye-off", 22., p::quiet_text()))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p::text())
                    .child(self.text(T::CaptureSigningIn)),
            )
            .child(self.text(T::CapturePrivacy));
        screen.style().aspect_ratio = Some(1.6);
        screen
    }

    fn status_line(
        &self,
        task: TaskId,
        j: &Journal,
        index: usize,
        frame_step: &Step,
        status: Status,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let time = self.capture_time(frame_step);
        let at = time.map(|time| self.text_with(T::CaptureFrameAt, &[("time", &time)]));
        let held = frame_step.key != j.steps[index].key;
        let (color, label, caption) = match &status {
            Status::Manual => (
                p::quiet_text(),
                Some(self.text(T::CaptureManualStatus)),
                None,
            ),
            Status::Waiting { .. } => (p::amber(), Some(self.text(T::CaptureWaiting)), at),
            Status::Live => (
                p::added(),
                Some(self.text(T::CaptureBrowsing)),
                at.filter(|_| held),
            ),
            Status::Done => (p::quiet_text(), Some(self.text(T::CaptureDone)), at),
            Status::Past => (p::quiet_text(), None, at),
        };
        let url = j.steps[index].url.clone();
        let action = match status {
            Status::Manual => self
                .resume_button(format!("capture-panel-resume-{task}"), task, cx)
                .into_any_element(),
            Status::Waiting { request } => text_button(self.text(T::CaptureSignIn), None, true)
                .id(SharedString::from(format!("capture-panel-sign-in-{task}")))
                .on_click(cx.listener(move |shell, _, _, cx| {
                    shell.set_capture_manual(task, Some(request.clone()), cx)
                }))
                .into_any_element(),
            _ if url.is_empty() => div().into_any_element(),
            _ => text_button(self.text(T::BrowserOpenInSystem), None, false)
                .id(SharedString::from(format!("capture-panel-open-{task}")))
                .on_click(cx.listener(move |shell, _, _, cx| shell.open_external_url(&url, cx)))
                .into_any_element(),
        };
        div()
            .h(px(40.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(6.))
            .text_size(px(13.))
            .text_color(p::muted())
            .child(dot(color))
            .when_some(label, |row, label| {
                row.child(div().min_w_0().truncate().child(label))
            })
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(px(12.5))
                    .text_color(p::quiet_text())
                    .when_some(caption, |c, caption| {
                        c.child(if label.is_some() {
                            format!("· {caption}")
                        } else {
                            caption
                        })
                    }),
            )
            .child(action)
    }

    /// Previous / next through the turn's steps. Reaching the last step
    /// follows the browser again.
    fn stepper(
        &self,
        task: TaskId,
        j: &Journal,
        index: usize,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let count = j.steps.len();
        let target = |i: Option<usize>| i.and_then(|i| j.steps.get(i)).map(|s| s.key.clone());
        let previous = target(index.checked_sub(1));
        let next = target(Some(index + 1));
        let arrow = |glyph: &'static str, id: &str, tip: T, key: Option<String>| {
            let enabled = key.is_some();
            icon_button(glyph)
                .id(SharedString::from(format!("{id}-{task}")))
                .when(!enabled, |b| b.opacity(0.35).cursor_default())
                .tooltip_text(cx, self.text(tip), ui_core::MOTION.tooltip_dense_delay)
                .on_click(cx.listener(move |shell, _, _, cx| {
                    if let Some(key) = key.clone() {
                        shell.select_capture(task, Some(key), cx)
                    }
                }))
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .text_size(px(12.))
            .text_color(p::quiet_text())
            .child(arrow(
                "chevron-left",
                "capture-previous",
                T::CapturePrevious,
                previous,
            ))
            .child(format!("{} / {count}", index + 1))
            .child(arrow("chevron-right", "capture-next", T::CaptureNext, next))
    }

    fn step_list(
        &self,
        task: TaskId,
        j: &Journal,
        index: usize,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let open = j.steps_open;
        let count = j.steps.len().to_string();
        let mut list = div().flex().flex_col().pl(px(16.)).pb(px(4.));
        if open {
            for (i, step) in j.steps.iter().enumerate() {
                let key = step.key.clone();
                list = list.child(
                    div()
                        .id(("capture-step", i))
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .px(px(7.))
                        .rounded(px(6.))
                        .text_size(px(13.))
                        .cursor_pointer()
                        .when(i == index, |row| row.bg(p::hover()))
                        .hover(|row| row.bg(p::hover()))
                        .child(
                            div()
                                .flex_none()
                                .text_color(p::muted())
                                .child(self.verb_text(step.verb())),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(p::quiet_text())
                                .child(step.subject().to_owned()),
                        )
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.select_capture(task, Some(key.clone()), cx)
                        })),
                );
            }
        }
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .id(SharedString::from(format!("capture-steps-{task}")))
                            .h_full()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .px(px(6.))
                            .rounded(px(6.))
                            .text_size(px(13.))
                            .text_color(p::muted())
                            .cursor_pointer()
                            .hover(|row| row.bg(p::hover()))
                            .child(self.text_with(T::CaptureCount, &[("count", &count)]))
                            .child(icon(
                                if open {
                                    "chevron-down"
                                } else {
                                    "chevron-right"
                                },
                                14.,
                                p::quiet_text(),
                            ))
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                shell.toggle_capture_steps(task, cx)
                            })),
                    )
                    .child(self.stepper(task, j, index, cx)),
            )
            .child(list)
    }
}
