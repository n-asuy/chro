//! The browser in the conversation: one card per turn. A running turn shows
//! its screen under a one-line header, a finished turn folds into one row
//! with a 60 x 40 capture, and the screen is never repeated while the right
//! pane shows it.
use super::parts::{dot, icon_button, text_button};
use super::*;

/// The hairline frame of every browser card (radius 8, padding-x 12).
fn frame() -> Div {
    div()
        .w_full()
        .min_w_0()
        .my(px(4.))
        .border_1()
        .border_color(p::card_border())
        .rounded(px(8.))
        .bg(p::card_bg())
        .overflow_hidden()
}

/// The 44 px header row: leading icon, heading, quiet host, then actions.
fn header(lead: &'static str, height: f32) -> Div {
    div()
        .h(px(height))
        .flex()
        .items_center()
        .gap(px(8.))
        .pl(px(12.))
        .pr(px(8.))
        .text_size(px(14.))
        .line_height(px(20.))
        .child(icon(lead, 15., p::quiet_text()))
}

fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .max_w(relative(0.6))
        .truncate()
        .text_color(p::text())
        .child(text.into())
}

fn quiet(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .flex_1()
        .truncate()
        .text_size(px(13.))
        .text_color(p::quiet_text())
        .child(text.into())
}

/// The activity-line grammar: a verb and what it was done to.
fn line(verb: &'static str, subject: &str) -> Div {
    div()
        .w_full()
        .min_w_0()
        .h(px(28.))
        .flex()
        .items_center()
        .gap(px(4.))
        .px(px(13.))
        .rounded(px(6.))
        .text_size(px(14.))
        .line_height(px(20.))
        .cursor_pointer()
        .hover(|s| s.bg(p::hover()))
        .child(div().flex_none().text_color(p::muted()).child(verb))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(p::quiet_text())
                .child(subject.to_owned()),
        )
}

impl ChroShell {
    pub(in crate::shell::conversation) fn capture_card(
        &self,
        tab: TabId,
        entries: &[DisplayEntry],
        live: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let task = self.task_id_for_tab(tab)?;
        let journal = self.conversation_model.read(cx).journals.get(&task)?;
        let entry = entries.iter().rev().find(|e| is_browser(e))?;
        let index = journal
            .steps
            .iter()
            .rposition(|s| s.key == entry.key && s.last)?;
        let approval = self.login_approval(tab, cx);
        let presence = journal.presence(index, live, approval.as_deref());
        let step = &journal.steps[index];
        let frame_step = journal.card_frame(index);
        let side = self.captures_shown_for(tab);
        let shape = presence.shape(side, frame_step.image.is_some());
        let key = step.key.clone();
        let element = match shape {
            Shape::Note => self.manual_card(task, cx),
            Shape::Resolved => {
                self.resolved_card(step.host(), presence == Presence::SignedIn { manual: true })
            }
            Shape::Pill => {
                let (host, pages) = journal.pages(index);
                self.finished_pill(tab, task, key, frame_step, host, pages, cx)
            }
            Shape::Line => {
                let verb = if presence == Presence::Live {
                    T::CaptureBrowsing
                } else {
                    T::CaptureBrowsed
                };
                line(self.text(verb), step.page())
                    .id(SharedString::from(format!("capture-line-{key}")))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        cx.stop_propagation();
                        shell.show_capture(task, Some(key.clone()), cx)
                    }))
                    .into_any_element()
            }
            Shape::Card(preview) => {
                let body = self.card_preview(tab, task, frame_step, preview, cx);
                let side_button = preview != Preview::Side;
                match presence {
                    Presence::SignIn { request } => {
                        self.sign_in_card(task, step.host(), request, side_button, body, cx)
                    }
                    _ => self.live_card(task, step, side_button, body, cx),
                }
            }
        };
        Some(element)
    }

    fn card_preview(
        &self,
        tab: TabId,
        task: TaskId,
        step: &Step,
        preview: Preview,
        cx: &Context<Self>,
    ) -> Option<Div> {
        match preview {
            Preview::Hidden => None,
            Preview::Frame => Some(
                div()
                    .px(px(12.))
                    .pb(px(12.))
                    .child(self.capture_screen(tab, step, false, cx)),
            ),
            Preview::Side => Some(
                div()
                    .h(px(32.))
                    .mt(px(-4.))
                    .mb(px(6.))
                    .ml(px(35.))
                    .mr(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(px(13.))
                    .text_color(p::muted())
                    .child(icon("panel-right", 14., p::quiet_text()))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .child(self.text(T::CaptureShownSide)),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("capture-close-{task}")))
                            .flex_none()
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .text_color(p::blue())
                            .child(self.text(T::CaptureCloseSide))
                            .on_click(cx.listener(|shell, _, _, cx| {
                                cx.stop_propagation();
                                shell.close_captures(cx)
                            })),
                    ),
            ),
        }
    }

    fn side_button(&self, task: TaskId, cx: &Context<Self>) -> impl IntoElement {
        icon_button("panel-right")
            .id(SharedString::from(format!("capture-side-{task}")))
            .tooltip_text(cx, self.text(T::CaptureOpen), ui_core::MOTION.tooltip_delay)
            .on_click(cx.listener(move |shell, _, _, cx| {
                cx.stop_propagation();
                shell.show_capture(task, None, cx)
            }))
    }

    fn external_button(&self, id: String, url: String, cx: &Context<Self>) -> impl IntoElement {
        text_button(
            self.text(T::BrowserOpenInSystem),
            Some("external-link"),
            false,
        )
        .id(SharedString::from(id))
        .on_click(cx.listener(move |shell, _, _, cx| {
            cx.stop_propagation();
            shell.open_external_url(&url, cx)
        }))
    }

    fn live_card(
        &self,
        task: TaskId,
        step: &Step,
        side_button: bool,
        body: Option<Div>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let url = step.url.clone();
        frame()
            .child(
                header("monitor", 44.)
                    .child(heading(self.doing_text(step.verb())))
                    .child(quiet(format!("· {}", step.host())))
                    .when(!url.is_empty(), |row| {
                        row.child(self.external_button(format!("capture-external-{task}"), url, cx))
                    })
                    .when(side_button, |row| row.child(self.side_button(task, cx))),
            )
            .children(body)
            .into_any_element()
    }

    fn sign_in_card(
        &self,
        task: TaskId,
        host: &str,
        request: String,
        side_button: bool,
        body: Option<Div>,
        cx: &Context<Self>,
    ) -> AnyElement {
        frame()
            .child(
                header("monitor", 44.)
                    .child(dot(p::amber()))
                    .child(heading(self.text(T::CaptureNeedsSignIn)))
                    .child(quiet(if host.is_empty() {
                        String::new()
                    } else {
                        format!("· {host}")
                    }))
                    .when(side_button, |row| row.child(self.side_button(task, cx)))
                    .child(
                        text_button(self.text(T::CaptureSignIn), None, true)
                            .id(SharedString::from(format!("capture-sign-in-{task}")))
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                cx.stop_propagation();
                                shell.set_capture_manual(task, Some(request.clone()), cx)
                            })),
                    ),
            )
            .children(body)
            .into_any_element()
    }

    /// Manual sign-in: the screen is neither captured nor kept, so the card
    /// carries only the heading, one note and the resume control.
    fn manual_card(&self, task: TaskId, cx: &Context<Self>) -> AnyElement {
        frame()
            .child(
                header("eye-off", 44.)
                    .child(heading(self.text(T::CaptureSigningIn)))
                    .child(quiet(format!("· {}", self.text(T::CaptureRecordingOff))))
                    .child(self.resume_button(format!("capture-resume-{task}"), task, cx)),
            )
            .child(
                div()
                    .pl(px(35.))
                    .pr(px(12.))
                    .pb(px(12.))
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .text_color(p::muted())
                    .child(self.text(T::CaptureManualNote)),
            )
            .into_any_element()
    }

    pub(super) fn resume_button(
        &self,
        id: String,
        task: TaskId,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        text_button(self.text(T::CaptureResume), None, true)
            .id(SharedString::from(id))
            .on_click(cx.listener(move |shell, _, _, cx| {
                cx.stop_propagation();
                shell.set_capture_manual(task, None, cx)
            }))
    }

    fn resolved_card(&self, host: &str, manual: bool) -> AnyElement {
        frame()
            .child(
                header("monitor", 40.)
                    .child(heading(
                        self.text_with(T::CaptureSignedIn, &[("host", host)]),
                    ))
                    .child(quiet(if manual {
                        format!("· {}", self.text(T::CaptureManualDone))
                    } else {
                        String::new()
                    }))
                    .child(
                        div()
                            .flex_none()
                            .h(px(20.))
                            .px(px(7.))
                            .mr(px(4.))
                            .flex()
                            .items_center()
                            .rounded(px(5.))
                            .text_size(px(12.))
                            .text_color(p::added())
                            .bg(p::success_alpha(0.12))
                            .child(self.text(T::CaptureDone)),
                    ),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn finished_pill(
        &self,
        tab: TabId,
        task: TaskId,
        key: String,
        frame_step: &Step,
        host: &str,
        pages: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let count = pages.max(1);
        let sub = if count == 1 {
            self.text_with(T::CapturePage, &[("host", host)])
        } else {
            self.text_with(
                T::CapturePages,
                &[("host", host), ("count", &count.to_string())],
            )
        };
        // A row wrapper lets the pill size to its content, as a chip does.
        let pill = div()
            .id(SharedString::from(format!("capture-pill-{key}")))
            .my(px(4.))
            .min_w(px(380.))
            .max_w_full()
            .flex()
            .items_center()
            .gap(px(12.))
            .pl(px(6.))
            .pr(px(10.))
            .py(px(6.))
            .border_1()
            .border_color(p::card_border())
            .rounded(px(10.))
            .bg(p::card_bg())
            .cursor_pointer()
            .hover(|s| s.bg(p::hover()))
            .child(
                div()
                    .flex_none()
                    .w(px(60.))
                    .h(px(40.))
                    .rounded(px(5.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(p::card_border())
                    .child(self.capture_image(tab, frame_step, false, ObjectFit::Cover, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(14.))
                            .line_height(px(20.))
                            .text_color(p::text())
                            .child(self.text(T::CaptureFinished)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .line_height(px(18.))
                            .text_color(p::quiet_text())
                            .child(sub),
                    ),
            )
            .child(icon("panel-right", 15., p::quiet_text()))
            .tooltip_text(cx, self.text(T::CaptureOpen), ui_core::MOTION.tooltip_delay)
            .on_click(cx.listener(move |shell, _, _, cx| {
                cx.stop_propagation();
                shell.show_capture(task, Some(key.clone()), cx)
            }));
        div().w_full().flex().child(pill).into_any_element()
    }

    /// Above the composer, only when no turn card can carry the request:
    /// a sign-in approval or manual control before any browser step.
    pub(in crate::shell::conversation) fn capture_handoff(
        &self,
        tab: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let task = self.task_id_for_tab(tab)?;
        let j = self.conversation_model.read(cx).journals.get(&task)?;
        if !j.steps.is_empty() {
            return None;
        }
        if j.guard.paused {
            return Some(
                div()
                    .mb(px(8.))
                    .child(self.manual_card(task, cx))
                    .into_any_element(),
            );
        }
        let request = self.login_approval(tab, cx)?;
        if j.resumed.as_ref() == Some(&request) {
            return None;
        }
        Some(
            div()
                .mb(px(8.))
                .child(self.sign_in_card(task, "", request, false, None, cx))
                .into_any_element(),
        )
    }
}
