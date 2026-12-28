//! The browser preview in the right pane: an address bar, one screen and a
//! status line, always for the latest step. There is no rewinding through
//! earlier steps; the conversation keeps one card per turn instead.
use super::parts::{dot, icon_button, text_button};
use super::*;

/// What the status line says about the latest step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Manual,
    Waiting { request: String },
    Live,
    Done,
}

impl Journal {
    pub(super) fn status(&self, index: usize, running: bool, approval: Option<&str>) -> Status {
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
        let Some(index) = j.latest() else {
            return empty();
        };
        let running = self.session_turn_running(tab, task, cx);
        let approval = self.login_approval(tab, cx);
        let status = j.status(index, running, approval.as_deref());
        let step = &j.steps[index];
        let frame_step = j.card_frame(index);
        let screen = if status == Status::Manual {
            self.manual_screen()
        } else if frame_step.image.is_none() {
            self.missing_screen(step, &status)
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
            .child(self.status_line(task, step, frame_step, status, cx))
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
        screen_notice(
            "eye-off",
            self.text(T::CaptureSigningIn),
            self.text(T::CapturePrivacy),
        )
    }

    /// A page with no capture of its own. Another site's screen never
    /// stands in for it, so the frame names the page's host instead.
    fn missing_screen(&self, step: &Step, status: &Status) -> Div {
        let note = match status {
            Status::Live => self.doing_text(step.verb()),
            _ => match self.locale() {
                Locale::Ja => "このページの画面キャプチャはありません",
                Locale::En => "No screen capture for this page",
            },
        };
        let host = match step.host() {
            "" => self.text(T::CaptureBrowser),
            host => host,
        };
        screen_notice("monitor", host.to_owned(), note)
    }

    fn status_line(
        &self,
        task: TaskId,
        step: &Step,
        frame_step: &Step,
        status: Status,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let at = frame_step
            .image
            .as_ref()
            .and_then(|_| self.capture_time(frame_step))
            .map(|time| self.text_with(T::CaptureFrameAt, &[("time", &time)]));
        let held = frame_step.key != step.key;
        let (color, label, caption) = match &status {
            Status::Manual => (p::quiet_text(), self.text(T::CaptureManualStatus), None),
            Status::Waiting { .. } => (p::amber(), self.text(T::CaptureWaiting), at),
            Status::Live => (
                p::added(),
                self.doing_text(step.verb()),
                at.filter(|_| held),
            ),
            Status::Done => (p::quiet_text(), self.text(T::CaptureDone), at),
        };
        // The address bar already opens the page; the line keeps its room
        // for what the browser is doing and offers only the sign-in controls.
        let action = match status {
            Status::Manual => Some(
                self.resume_button(format!("capture-panel-resume-{task}"), task, cx)
                    .into_any_element(),
            ),
            Status::Waiting { request } => Some(
                text_button(self.text(T::CaptureSignIn), None, true)
                    .id(SharedString::from(format!("capture-panel-sign-in-{task}")))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        shell.set_capture_manual(task, Some(request.clone()), cx)
                    }))
                    .into_any_element(),
            ),
            Status::Live | Status::Done => None,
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
            .child(div().min_w_0().truncate().child(label))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(px(12.5))
                    .text_color(p::quiet_text())
                    .when_some(caption, |c, caption| c.child(format!("· {caption}"))),
            )
            .children(action)
    }
}

/// A quiet frame in place of the screen, at the screen's usual proportions.
fn screen_notice(glyph: &'static str, title: impl Into<SharedString>, note: &'static str) -> Div {
    let mut screen = div()
        .w_full()
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.))
        .px(px(48.))
        .rounded(px(6.))
        .border_1()
        .border_color(p::card_border())
        .bg(p::card_bg())
        .text_size(px(13.))
        .line_height(px(20.))
        .text_color(p::muted())
        .text_center()
        .child(icon(glyph, 22., p::quiet_text()))
        .child(
            div()
                .max_w_full()
                .truncate()
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p::text())
                .child(title.into()),
        )
        .child(note);
    screen.style().aspect_ratio = Some(1.6);
    screen
}
