//! The resident runtime as the settings see it: the state every background
//! surface shares, the operations on the process, and its dialogs.
//!
//! The surfaces themselves live where people look for them: what the app
//! does in the background in Settings › 一般 ([`super::background`]), where
//! sessions run in Settings › 接続 ([`super::run_location`]), and the
//! runtime's status and controls in Settings › 開発用
//! ([`super::local_runtime`]). Every read and operation goes through the
//! process's [`BackendHost`] hook ([`ShellHost::backend`]), so the pages work
//! the same over the host's hook, a preview, or the default that reports no
//! resident runtime.

use super::run_location::{PendingLocation, RemoteForm};
use super::*;
use crate::backend_control::{
    BackendHost, BackendPhase, BackendPreferences, BackendStatus, PreviewScenario, RunningSession,
};
use crate::shell::host::ShellHost;

/// A click listener that runs the background control named `$control`.
macro_rules! resident_control {
    ($cx:expr, $control:expr) => {{
        let control: &'static str = $control;
        $cx.surface_listener(
            move |shell: &mut ChroShell,
                  _event: &ClickEvent,
                  window: &mut Window,
                  cx: &mut Context<ChroShell>| {
                shell.handle_resident_backend_control(control, window, cx);
            },
        )
    }};
}
pub(in crate::shell) use resident_control;

/// How often the runtime card and the update notice read the status again
/// while either is shown.
pub(in crate::shell) const STATUS_POLL: Duration = Duration::from_secs(5);

/// The text sizes of the background surfaces' dialogs and tables.
pub(super) const BODY_SIZE: f32 = 12.5;
const STOP_DIALOG_TOP: f32 = 200.0;
/// The width of a dialog with two buttons.
pub(in crate::shell) const DIALOG_WIDTH: f32 = 440.0;

/// The status the runtime card last read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::shell) enum ResidentLoad {
    #[default]
    NotLoaded,
    Loading,
    /// `None`: no resident runtime is attached.
    Ready(Option<Box<BackendStatus>>),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct QuitConfirm {
    pub(in crate::shell) sessions: Vec<RunningSession>,
    pub(in crate::shell) dont_ask: bool,
}

/// Everything the background surfaces hold for a window.
#[derive(Default)]
pub(in crate::shell) struct ResidentBackendUi {
    pub(in crate::shell) load: ResidentLoad,
    /// Answers to an older read are dropped.
    revision: u64,
    pub(in crate::shell) preferences: BackendPreferences,
    /// An operation is in flight; the controls wait for it.
    pub(in crate::shell) busy: bool,
    pub(in crate::shell) action_error: Option<String>,
    pub(in crate::shell) stop_confirm: bool,
    pub(in crate::shell) restart_confirm: bool,
    pub(in crate::shell) quit_confirm: Option<QuitConfirm>,
    /// The run location the user picked and has not switched to yet.
    pub(super) pending_location: Option<PendingLocation>,
    pub(in crate::shell) remote: Option<RemoteForm>,
    pub(super) log_tail: Option<Vec<String>>,
    poll_scheduled: bool,
    pub(in crate::shell) focus: Option<FocusHandle>,
}

impl ResidentBackendUi {
    /// The attached runtime's status, once read.
    pub(in crate::shell) fn status(&self) -> Option<&BackendStatus> {
        match &self.load {
            ResidentLoad::Ready(status) => status.as_deref(),
            ResidentLoad::NotLoaded | ResidentLoad::Loading | ResidentLoad::Failed(_) => None,
        }
    }

    /// A resident runtime is attached: quitting may leave it running.
    pub(in crate::shell) fn resident(&self) -> bool {
        self.status().is_some()
    }
}

/// How a background control looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ControlStyle {
    Outline,
    /// Outlined with destructive text: Force stop, Stop All and Quit.
    Danger,
    /// Destructive fill: the confirmation of a destructive action.
    DangerFill,
    Primary,
    Ghost,
}

/// A 28px button from the background surfaces' design.
pub(in crate::shell) fn backend_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    leading_icon: Option<&'static str>,
    style: ControlStyle,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    let text = match style {
        ControlStyle::Outline => p::text(),
        ControlStyle::Danger => p::error_text(),
        ControlStyle::DangerFill => p::hex(0xffffff),
        ControlStyle::Primary => p::primary_foreground(),
        ControlStyle::Ghost => p::muted(),
    };
    div()
        .id(id)
        .flex_none()
        .h(px(28.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .rounded(px(7.0))
        .text_size(px(BODY_SIZE))
        .text_color(text)
        .whitespace_nowrap()
        .map(|button| match style {
            ControlStyle::Outline | ControlStyle::Danger => button
                .border_1()
                .border_color(p::card_border())
                .bg(p::card_bg())
                .shadow(p::raised_shadows()),
            ControlStyle::DangerFill => button.bg(p::error_text()).shadow(p::raised_shadows()),
            ControlStyle::Primary => button.bg(p::blue()).shadow(p::raised_shadows()),
            ControlStyle::Ghost => button,
        })
        .when_some(leading_icon, |button, name| {
            button.child(icon(name, 13.0, text))
        })
        .child(label.into())
        .when(!enabled, |button| button.opacity(0.45).cursor_not_allowed())
        .when(enabled, |button| {
            button
                .focusable()
                .tab_stop(true)
                .focus_visible(p::focus_ring_style)
                .cursor_pointer()
                .hover(move |hover| match style {
                    ControlStyle::Outline | ControlStyle::Danger | ControlStyle::Ghost => {
                        hover.bg(p::hover())
                    }
                    ControlStyle::DangerFill | ControlStyle::Primary => hover.opacity(0.9),
                })
                .on_click(on_click)
        })
}

/// A 14px checkbox mark.
pub(in crate::shell) fn checkbox_mark(checked: bool) -> Div {
    div()
        .flex_none()
        .size(px(14.0))
        .rounded(px(4.0))
        .border_1()
        .flex()
        .items_center()
        .justify_center()
        .when(checked, |mark| {
            mark.border_color(p::blue()).bg(p::blue()).child(icon(
                "check",
                11.0,
                p::primary_foreground(),
            ))
        })
        .when(!checked, |mark| {
            mark.border_color(p::border_strong()).bg(p::card_bg())
        })
}

/// The error of the last failed operation, under the control that ran it.
pub(super) fn action_error_line(error: String) -> Div {
    div()
        .px(px(2.0))
        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
        .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
        .text_color(p::error_text())
        .child(error)
}

impl ChroShell {
    // -- State --------------------------------------------------------------

    /// Reads the status and preferences again from the runtime hook.
    pub(in crate::shell) fn refresh_resident_backend(&mut self, cx: &mut Context<Self>) {
        let backend = ShellHost::backend(cx);
        self.resident.preferences = backend.preferences();
        self.resident.revision = self.resident.revision.wrapping_add(1);
        let revision = self.resident.revision;
        if self.resident.load == ResidentLoad::NotLoaded {
            self.resident.load = ResidentLoad::Loading;
        }
        let status = backend.status();
        cx.spawn(async move |shell, cx| {
            let result = status.await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.resident.revision != revision {
                    return;
                }
                shell.resident.load = match result {
                    Ok(status) => ResidentLoad::Ready(status.map(Box::new)),
                    Err(error) => ResidentLoad::Failed(error.to_string()),
                };
                shell.schedule_resident_poll(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Settings › 開発用, where the runtime's status shows, is the page on
    /// screen, in the settings dialog or a settings tab.
    fn runtime_status_visible(&self) -> bool {
        self.settings_state.settings_section == crate::settings_view::SettingsSection::Developer
            && (self.settings_state.settings_modal_open
                || matches!(
                    self.active_surface_tab().map(|tab| &tab.kind),
                    Some(TabKind::Settings)
                ))
    }

    /// Reads the status again in a few seconds while the runtime card or
    /// the update notice is shown.
    fn schedule_resident_poll(&mut self, cx: &mut Context<Self>) {
        let draining = self
            .resident
            .status()
            .is_some_and(|status| status.phase() == BackendPhase::Draining);
        if !(draining || self.runtime_status_visible()) {
            return;
        }
        if std::mem::replace(&mut self.resident.poll_scheduled, true) {
            return;
        }
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(STATUS_POLL).await;
            let _ = shell.update(cx, |shell, cx| {
                shell.resident.poll_scheduled = false;
                shell.refresh_resident_backend(cx);
            });
        })
        .detach();
    }

    /// Runs `operation` on the hook, then reads the status again; a failure
    /// is shown under the control that ran it, `done` sees the answer.
    pub(in crate::shell) fn run_resident_operation<R: 'static>(
        &mut self,
        operation: impl FnOnce(&dyn BackendHost) -> ui_core::host::HostFuture<R>,
        done: impl FnOnce(&mut Self, R, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let backend = ShellHost::backend(cx);
        let future = operation(&*backend);
        self.resident.busy = true;
        self.resident.action_error = None;
        cx.notify();
        cx.spawn(async move |shell, cx| {
            let result = future.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.resident.busy = false;
                match result {
                    Ok(value) => done(shell, value, cx),
                    Err(error) => {
                        shell.resident.action_error =
                            Some(shell.text_with(
                                T::BackendActionFailed,
                                &[("error", &error.to_string())],
                            ));
                    }
                }
                shell.refresh_resident_backend(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Changes the preferences now and saves them through the hook.
    pub(in crate::shell) fn save_resident_preferences(
        &mut self,
        change: impl FnOnce(&mut BackendPreferences),
        cx: &mut Context<Self>,
    ) {
        change(&mut self.resident.preferences);
        let preferences = self.resident.preferences.clone();
        self.run_resident_operation(
            move |backend| backend.set_preferences(preferences),
            |_, (), _| {},
            cx,
        );
    }

    /// Restart when idle: the runtime drains and restarts once its turns
    /// finish (at once with none running). A stopped runtime starts.
    pub(super) fn restart_resident_backend(&mut self, cx: &mut Context<Self>) {
        let stopped = self
            .resident
            .status()
            .is_some_and(|status| status.phase() == BackendPhase::Stopped);
        if stopped {
            self.restart_resident_backend_now(cx);
            return;
        }
        self.run_resident_operation(
            |backend| backend.drain(),
            |shell, drain, cx| {
                if !drain.draining {
                    shell.show_toast(shell.text(T::BackendRestarted).to_owned(), false, cx);
                }
            },
            cx,
        );
    }

    /// Interrupt running turns and start the runtime again now.
    pub(in crate::shell) fn restart_resident_backend_now(&mut self, cx: &mut Context<Self>) {
        self.resident.restart_confirm = false;
        let target = self.resident.status().and_then(|status| {
            crate::backend_control::drain_notice(status, &app_version())
                .and_then(|notice| notice.target_version)
        });
        self.run_resident_operation(
            |backend| backend.restart_now(),
            move |shell, _stop, cx| {
                let message = match &target {
                    Some(version) => shell.text_with(T::BackendUpdated, &[("version", version)]),
                    None => shell.text(T::BackendRestarted).to_owned(),
                };
                shell.show_toast(message, false, cx);
            },
            cx,
        );
    }

    pub(super) fn open_resident_stop_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.resident.stop_confirm = true;
        self.focus_resident_overlay(window, cx);
        cx.notify();
    }

    pub(in crate::shell) fn close_resident_stop_confirm(&mut self, cx: &mut Context<Self>) {
        self.resident.stop_confirm = false;
        cx.notify();
    }

    pub(in crate::shell) fn confirm_resident_stop(&mut self, cx: &mut Context<Self>) {
        self.resident.stop_confirm = false;
        self.run_resident_operation(
            |backend| backend.stop(),
            |shell, _stop, cx| {
                shell.show_toast(shell.text(T::BackendStopped).to_owned(), false, cx);
            },
            cx,
        );
    }

    /// Moves keyboard focus to an overlay, so Return and Escape reach it.
    pub(in crate::shell) fn focus_resident_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = self
            .resident
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        window.focus(&focus, cx);
    }

    pub(in crate::shell) fn set_backend_preview(
        &mut self,
        scenario: Option<PreviewScenario>,
        cx: &mut Context<Self>,
    ) {
        ShellHost::preview_backend(cx, scenario);
        self.resident = ResidentBackendUi {
            focus: self.resident.focus.take(),
            ..ResidentBackendUi::default()
        };
        self.refresh_resident_backend(cx);
        cx.refresh_windows();
    }

    /// Runs an accessibility or automation control of the background
    /// surfaces; `false` when `control` is not one of them.
    pub(in crate::shell) fn handle_resident_backend_control(
        &mut self,
        control: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match control {
            "backend.stop:confirm" => self.confirm_resident_stop(cx),
            "backend.stop:cancel" => self.close_resident_stop_confirm(cx),
            _ => {
                return self.handle_background_control(control, cx)
                    || self.handle_run_location_control(control, window, cx)
                    || self.handle_local_runtime_control(control, window, cx)
                    || self.handle_resident_lifecycle_control(control, window, cx);
            }
        }
        true
    }

    // -- Stop confirmation --------------------------------------------------

    pub(in crate::shell) fn resident_stop_dialog(&self, cx: &mut Context<Self>) -> AnyElement {
        let running = self
            .resident
            .status()
            .map(|status| status.running_turns)
            .unwrap_or(0);
        let count = running.to_string();
        let (description, confirm) = match running {
            0 => (
                self.text(T::BackendStopDescriptionIdle).to_owned(),
                self.text(T::BackendStop).to_owned(),
            ),
            1 => (
                self.text(T::BackendStopDescriptionOne).to_owned(),
                self.text_with(T::BackendStopConfirm, &[("count", &count)]),
            ),
            _ => (
                self.text_with(T::BackendStopDescriptionMany, &[("count", &count)]),
                self.text_with(T::BackendStopConfirm, &[("count", &count)]),
            ),
        };
        let actions = div()
            .flex()
            .justify_end()
            .gap(px(8.0))
            .child(backend_button(
                "backend-stop-cancel",
                self.text(T::CancelButtonLabel),
                None,
                ControlStyle::Outline,
                true,
                resident_control!(cx, "backend.stop:cancel"),
            ))
            .child(backend_button(
                "backend-stop-confirm",
                confirm,
                None,
                ControlStyle::DangerFill,
                true,
                resident_control!(cx, "backend.stop:confirm"),
            ))
            .into_any_element();
        self.resident_dialog(
            ResidentDialog {
                id: "backend-stop",
                top: STOP_DIALOG_TOP,
                width: DIALOG_WIDTH,
                title: self.text(T::BackendStopTitle).into(),
                description: description.into(),
                cancel: "backend.stop:cancel",
                confirm: "backend.stop:confirm",
            },
            None,
            actions,
            cx,
        )
    }

    /// A dialog of the background surfaces over a scrim: a panel at the
    /// spec's top, a 14px title, 12.5px text, then `body` and `actions`.
    /// Escape runs the spec's `cancel` and Return its `confirm`.
    pub(in crate::shell) fn resident_dialog(
        &self,
        spec: ResidentDialog,
        body: Option<AnyElement>,
        actions: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ResidentDialog {
            id,
            top,
            width,
            title,
            description,
            cancel,
            confirm,
        } = spec;
        let focus = self.resident.focus.clone();
        div()
            .id(SharedString::from(format!("{id}-backdrop")))
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(top))
            .px(px(24.0))
            .backdrop_motion(p::backdrop())
            .on_click(resident_control!(cx, cancel))
            .child(
                div()
                    .id(id)
                    .when_some(focus, |dialog, focus| dialog.track_focus(&focus))
                    .w(px(width))
                    .max_w_full()
                    .pt(px(20.0))
                    .px(px(20.0))
                    .pb(px(16.0))
                    .flex()
                    .flex_col()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .shadow(p::popover_shadows())
                    .on_click(|_event, _window, cx| cx.stop_propagation())
                    .on_key_down(cx.surface_listener(
                        move |shell, event: &KeyDownEvent, window, cx| {
                            let control = match event.keystroke.key.as_str() {
                                "escape" => cancel,
                                "enter" => confirm,
                                _ => return,
                            };
                            cx.stop_propagation();
                            shell.handle_resident_backend_control(control, window, cx);
                        },
                    ))
                    .child(
                        div()
                            .mb(px(6.0))
                            .text_size(px(14.0))
                            .line_height(px(20.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(p::text())
                            .child(title),
                    )
                    .child(
                        div()
                            .mb(px(12.0))
                            .text_size(px(BODY_SIZE))
                            .line_height(px(21.0))
                            .text_color(p::muted())
                            .child(description),
                    )
                    .children(body)
                    .child(actions)
                    .dialog_content_motion(),
            )
            .into_any_element()
    }
}

/// What a background dialog shows and which controls Escape and Return run.
pub(in crate::shell) struct ResidentDialog {
    pub(in crate::shell) id: &'static str,
    pub(in crate::shell) top: f32,
    pub(in crate::shell) width: f32,
    pub(in crate::shell) title: SharedString,
    pub(in crate::shell) description: SharedString,
    pub(in crate::shell) cancel: &'static str,
    pub(in crate::shell) confirm: &'static str,
}

/// The product version the UI runs.
pub(in crate::shell) fn app_version() -> String {
    crate::product::recorded_version()
        .unwrap_or("0.0.0")
        .to_owned()
}
