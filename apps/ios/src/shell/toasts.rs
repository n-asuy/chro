//! The desktop's toast: a title, an optional description and action on a
//! dark card above the composer, gone after a few seconds (SwiftUI app:
//! DesignSystem/Toast.swift).
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use gpui::{div, prelude::*, px, App, Context, IntoElement, SharedString, Task, Window};
use std::rc::Rc;
use std::time::Duration;

pub const DEFAULT_DURATION: Duration = Duration::from_secs(4);

/// What a toast's button does.
pub type Perform = Rc<dyn Fn(&mut Window, &mut App)>;

/// The toast's button; using it closes the toast.
#[derive(Clone)]
pub struct ToastAction {
    pub title: SharedString,
    pub perform: Perform,
}

#[derive(Clone)]
pub struct Toast {
    pub title: SharedString,
    pub description: Option<SharedString>,
    pub action: Option<ToastAction>,
}

#[derive(Default)]
pub struct Toasts {
    current: Option<Toast>,
    dismissal: Option<Task<()>>,
}

impl Toasts {
    pub fn show(&mut self, toast: Toast, duration: Duration, cx: &mut Context<Self>) {
        self.current = Some(toast);
        let timer = cx.background_executor().timer(duration);
        self.dismissal = Some(cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| {
                this.current = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub fn title(&mut self, title: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.show(
            Toast {
                title: title.into(),
                description: None,
                action: None,
            },
            DEFAULT_DURATION,
            cx,
        );
    }

    pub fn current(&self) -> Option<&Toast> {
        self.current.as_ref()
    }
}

impl Render for Toasts {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(toast) = self.current.clone() else {
            return div();
        };
        let card = cx.palette().toast;
        let white = gpui::white();
        let has_action = toast.action.is_some();
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(120.))
            .px(px(16.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .pl(px(14.))
                    .pr(px(if has_action { 4. } else { 14. }))
                    .rounded(px(8.))
                    .bg(card)
                    .shadow(vec![gpui::BoxShadow {
                        color: gpui::hsla(0., 0., 0., 0.12),
                        offset: gpui::point(px(0.), px(3.)),
                        blur_radius: px(8.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .text_color(white)
                    .child(
                        div()
                            .flex_1()
                            .py(px(12.))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_style(TextStyle::new(13.5).weight(600.))
                                    .child(toast.title),
                            )
                            .when_some(toast.description, |column, description| {
                                column.child(
                                    div().text_style(TextStyle::new(13.5)).child(description),
                                )
                            }),
                    )
                    .when_some(toast.action, |row, action| {
                        row.child(
                            div()
                                .id("toast-action")
                                .px(px(10.))
                                .min_h(px(44.))
                                .flex()
                                .items_center()
                                .rounded(px(6.))
                                .active(|s| s.bg(gpui::hsla(0., 0., 1., 0.15)))
                                .text_style(TextStyle::new(13.5).weight(600.))
                                .child(action.title.clone())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.current = None;
                                    this.dismissal = None;
                                    cx.notify();
                                    (action.perform)(window, cx);
                                })),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn a_toast_goes_after_its_duration_and_the_next_replaces_it(cx: &mut TestAppContext) {
        cx.update(crate::theme::Theme::install_for_tests);
        let toasts = cx.new(|_| Toasts::default());
        toasts.update(cx, |t, cx| t.title("Archived", cx));
        toasts.update(cx, |t, cx| t.title("Deleted", cx));
        toasts.read_with(cx, |t, _| assert_eq!(t.current().unwrap().title, "Deleted"));
        cx.executor()
            .advance_clock(DEFAULT_DURATION + Duration::from_millis(10));
        cx.run_until_parked();
        toasts.read_with(cx, |t, _| assert!(t.current().is_none()));
    }
}
