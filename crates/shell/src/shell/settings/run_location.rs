//! Settings › Cloud・接続先 › セッションの実行先: this computer or a remote host. A
//! remote host is checked (reachable, token, version) before the window
//! switches to it; the token goes to the platform keychain, never to the
//! preferences.

use super::resident::{
    action_error_line, backend_button, resident_control, ControlStyle, BODY_SIZE,
};
use super::*;
use crate::backend_control::{
    host_of, version_label, RemoteCheck, RemoteEndpoint, RemoteRoute, RunLocation,
};
use crate::settings_view::{settings_value_row, SettingsValueRowState};

/// Wide enough for the longest choice in either language.
const CHOICE_WIDTH: f32 = 232.0;
use fluid_ui::TextInput;

/// A pause in typing a remote host checks it.
const CHECK_DEBOUNCE: Duration = Duration::from_millis(450);
const LABEL_WIDTH: f32 = 150.0;
const FIELD_LABEL_WIDTH: f32 = 72.0;

const MENU: &str = "settings.run-location:menu";
const THIS_MAC: &str = "settings.run-location:this-mac";
const REMOTE: &str = "settings.run-location:remote";
const ROUTE_TAILSCALE: &str = "settings.run-location-route:tailscale";
const ROUTE_SSH_TUNNEL: &str = "settings.run-location-route:ssh-tunnel";
const SWITCH: &str = "settings.run-location:switch";
const CANCEL: &str = "settings.run-location:cancel";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) enum PendingLocation {
    ThisMac,
    Remote,
}

impl PendingLocation {
    fn of(location: &RunLocation) -> Self {
        match location {
            RunLocation::ThisMac => Self::ThisMac,
            RunLocation::Remote(_) => Self::Remote,
        }
    }
}

/// A remote host being checked before the window switches to it.
pub(in crate::shell) struct RemoteForm {
    pub(in crate::shell) host: Entity<TextInput>,
    pub(in crate::shell) token: Entity<TextInput>,
    route: RemoteRoute,
    check: RemoteCheckState,
    generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RemoteCheckState {
    Idle,
    Checking,
    Done(RemoteCheck),
    Failed(String),
}

impl ChroShell {
    /// The location the menu shows as chosen.
    fn chosen_location(&self) -> PendingLocation {
        self.resident
            .pending_location
            .unwrap_or(PendingLocation::of(&self.resident.preferences.location))
    }

    fn choose_run_location(
        &mut self,
        choice: PendingLocation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_state.settings_menu_open = None;
        if choice == PendingLocation::of(&self.resident.preferences.location) {
            self.cancel_run_location(cx);
            return;
        }
        self.resident.pending_location = Some(choice);
        if choice == PendingLocation::Remote && self.resident.remote.is_none() {
            self.open_remote_form(window, cx);
        }
        cx.notify();
    }

    fn cancel_run_location(&mut self, cx: &mut Context<Self>) {
        self.resident.pending_location = None;
        self.resident.remote = None;
        cx.notify();
    }

    fn open_remote_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shell = cx.weak_entity();
        let input = |cx: &mut Context<Self>, placeholder: &str, masked: bool| {
            let input = crate::input_chrome::build_text_input(cx, placeholder.to_owned());
            let change = shell.clone();
            input.update(cx, |input, _cx| {
                input.set_masked(masked);
                input.set_compact(true);
                input.set_on_change(move |_value, _window, cx| {
                    let _ = change.update(cx, |shell, cx| shell.remote_form_changed(cx));
                });
            });
            input
        };
        let host = input(cx, "http://host:4310", false);
        let token = input(cx, "", true);
        let route = match &self.resident.preferences.location {
            RunLocation::Remote(endpoint) => endpoint.route,
            RunLocation::ThisMac => RemoteRoute::Tailscale,
        };
        window.focus(&host.read(cx).focus_handle(), cx);
        self.resident.remote = Some(RemoteForm {
            host,
            token,
            route,
            check: RemoteCheckState::Idle,
            generation: 0,
        });
    }

    fn remote_form_values(&self, cx: &App) -> Option<(RemoteEndpoint, String)> {
        let form = self.resident.remote.as_ref()?;
        Some((
            RemoteEndpoint {
                url: form.host.read(cx).content().trim().to_owned(),
                route: form.route,
            },
            form.token.read(cx).content().to_owned(),
        ))
    }

    /// The fields changed: check the host after a pause in typing.
    fn remote_form_changed(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.resident.remote.as_mut() else {
            return;
        };
        form.generation = form.generation.wrapping_add(1);
        let generation = form.generation;
        form.check = RemoteCheckState::Idle;
        cx.notify();
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(CHECK_DEBOUNCE).await;
            let _ = shell.update(cx, |shell, cx| shell.check_remote_host(generation, cx));
        })
        .detach();
    }

    fn check_remote_host(&mut self, generation: u64, cx: &mut Context<Self>) {
        let Some((endpoint, token)) = self.remote_form_values(cx) else {
            return;
        };
        let Some(form) = self.resident.remote.as_mut() else {
            return;
        };
        if form.generation != generation {
            return;
        }
        if endpoint.url.is_empty() {
            form.check = RemoteCheckState::Idle;
            cx.notify();
            return;
        }
        form.check = RemoteCheckState::Checking;
        let check = crate::shell::host::ShellHost::backend(cx).verify_remote(endpoint, token);
        cx.notify();
        cx.spawn(async move |shell, cx| {
            let result = check.await;
            let _ = shell.update(cx, |shell, cx| {
                let Some(form) = shell.resident.remote.as_mut() else {
                    return;
                };
                if form.generation != generation {
                    return;
                }
                form.check = match result {
                    Ok(check) => RemoteCheckState::Done(check),
                    Err(error) => RemoteCheckState::Failed(error.to_string()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Checks the remote host now, without waiting for a pause in typing.
    #[cfg(test)]
    pub(in crate::shell) fn check_remote_host_now(&mut self, cx: &mut Context<Self>) {
        if let Some(generation) = self.resident.remote.as_ref().map(|form| form.generation) {
            self.check_remote_host(generation, cx);
        }
    }

    fn set_remote_route(&mut self, route: RemoteRoute, cx: &mut Context<Self>) {
        if let Some(form) = self.resident.remote.as_mut() {
            if form.route != route {
                form.route = route;
                self.remote_form_changed(cx);
            }
        }
    }

    fn remote_check_passed(&self) -> bool {
        matches!(
            self.resident.remote.as_ref().map(|form| &form.check),
            Some(RemoteCheckState::Done(check)) if check.passed()
        )
    }

    /// Attach to the location the menu chose.
    fn switch_run_location(&mut self, cx: &mut Context<Self>) {
        let (location, token) = match self.chosen_location() {
            PendingLocation::ThisMac => (RunLocation::ThisMac, None),
            PendingLocation::Remote => {
                let Some((endpoint, token)) = self.remote_form_values(cx) else {
                    return;
                };
                if !self.remote_check_passed() {
                    return;
                }
                (RunLocation::Remote(endpoint), Some(token))
            }
        };
        self.run_resident_operation(
            move |backend| backend.switch_location(location, token),
            |shell, (), cx| {
                shell.resident.pending_location = None;
                shell.resident.remote = None;
                shell.resident.log_tail = None;
                cx.notify();
            },
            cx,
        );
    }

    /// The run location controls; `false` when `control` is not one.
    pub(super) fn handle_run_location_control(
        &mut self,
        control: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match control {
            MENU => self.toggle_settings_menu(crate::settings_view::SettingsMenu::RunLocation, cx),
            THIS_MAC => self.choose_run_location(PendingLocation::ThisMac, window, cx),
            REMOTE => self.choose_run_location(PendingLocation::Remote, window, cx),
            ROUTE_TAILSCALE => self.set_remote_route(RemoteRoute::Tailscale, cx),
            ROUTE_SSH_TUNNEL => self.set_remote_route(RemoteRoute::SshTunnel, cx),
            SWITCH => self.switch_run_location(cx),
            CANCEL => self.cancel_run_location(cx),
            _ => return false,
        }
        true
    }

    pub(in crate::shell) fn route_label(&self, route: RemoteRoute) -> &'static str {
        match route {
            RemoteRoute::Tailscale => self.text(T::BackendRemoteRouteTailscale),
            RemoteRoute::SshTunnel => self.text(T::BackendRemoteRouteSshTunnel),
        }
    }

    /// What the menu shows: this computer, the attached host, or the remote
    /// host being set up.
    fn run_location_label(&self, chosen: PendingLocation) -> String {
        match (chosen, &self.resident.preferences.location) {
            (PendingLocation::ThisMac, _) => self.text(T::BackendLocationThisMac).to_owned(),
            (PendingLocation::Remote, RunLocation::Remote(endpoint))
                if self.resident.pending_location.is_none() =>
            {
                host_of(&endpoint.url)
                    .unwrap_or(endpoint.url.as_str())
                    .to_owned()
            }
            (PendingLocation::Remote, _) => self.text(T::BackendRunRemote).to_owned(),
        }
    }

    // -- Page ---------------------------------------------------------------

    pub(in crate::shell) fn cloud_locations_page(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(SETTINGS_SECTION_GAP))
            .child(settings_page_header(
                self.text(T::SettingsTabsCloudLocations),
                Some(self.text(T::CloudLocationsDescription).into()),
            ))
            .child(self.render_cloud_locations_cloud_section(cx))
            .when(self.remote_hosts_enabled(), |page| {
                page.child(self.remote_hosts_settings_content(cx))
            })
            .child(self.run_location_section(cx))
            .into_any_element()
    }

    fn render_cloud_locations_cloud_section(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.cloud.access.enabled() {
            return settings_section(
                self.text(T::CloudLocationCloud),
                Some(self.text(T::CloudVmDescription)),
            )
            .child(settings_card().child(self.cloud_vm_panel(None, cx)))
            .into_any_element();
        }
        settings_section(self.text(T::CloudLocationCloud), None)
            .child(self.cloud_access_row(cx))
            .into_any_element()
    }

    pub(in crate::shell) fn connections_page(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(SETTINGS_SECTION_GAP))
            .child(settings_page_header(
                self.text(T::SettingsTabsConnections),
                None,
            ))
            .child(self.accounts_section(cx))
            .child(
                settings_card().child(
                    settings_row(
                        self.text(T::ConnectionsWebhookKeys),
                        Some(self.text(T::ConnectionsWebhookKeysDescription)),
                    )
                    .child(native_button(
                        "connections-webhook-automations",
                        self.text(T::AutomationsTitle),
                        false,
                        false,
                        ui_core::ButtonVariant::Outline,
                        cx.surface_listener(|shell, _event, window, cx| {
                            shell.close_settings(window, cx);
                            shell.open_automations(cx);
                        }),
                    )),
                ),
            )
            .into_any_element()
    }

    fn run_location_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let chosen = self.chosen_location();
        let menu_open = self.settings_state.settings_menu_open
            == Some(crate::settings_view::SettingsMenu::RunLocation);
        let menu_row = div()
            .w_full()
            .relative()
            .child(self.laid_out_for(
                vec![MENU.into()],
                settings_value_row(
                    "run-location",
                    self.text(T::RunLocationTitle),
                    self.text(T::RunLocationDescription),
                    self.run_location_label(chosen),
                    SettingsValueRowState {
                        expanded: menu_open,
                        disabled: self.resident.busy,
                        border_top: false,
                        control_width: CHOICE_WIDTH,
                    },
                    cx.surface_listener(|shell, event: &ClickEvent, window, cx| {
                        if event.standard_click() {
                            cx.stop_propagation();
                            shell.handle_resident_backend_control(MENU, window, cx);
                        }
                    }),
                ),
            ))
            .children(self.surfaces.render(
                "settings-run-location",
                menu_open.then_some(()),
                POPUP_DURATION,
                |()| {
                    let rows = [
                        (
                            THIS_MAC,
                            T::BackendLocationThisMac,
                            PendingLocation::ThisMac,
                        ),
                        (REMOTE, T::BackendRunRemote, PendingLocation::Remote),
                    ]
                    .into_iter()
                    .map(|(control, label, location)| {
                        self.laid_out_for(
                            vec![control.into()],
                            settings_agent_select_row(
                                control,
                                self.text(label),
                                chosen == location,
                                resident_control!(cx, control),
                            ),
                        )
                    })
                    .collect();
                    gpui::deferred(
                        settings_agent_select_menu(
                            "run-location-menu",
                            self.text(T::RunLocationTitle),
                            rows,
                        )
                        .popup_motion(PopupSide::Bottom),
                    )
                    .with_priority(50)
                    .into_any_element()
                },
            ));
        let detail = self.run_location_detail(chosen, cx);
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                settings_card()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(menu_row)
                    .children(detail.map(|detail| {
                        div()
                            .w_full()
                            .px(px(SETTINGS_ROW_PADDING_X))
                            .py(px(12.0))
                            .border_t_1()
                            .border_color(p::card_border_alpha(0.3))
                            .child(detail)
                    })),
            )
            .children(self.resident.action_error.clone().map(action_error_line))
            .into_any_element()
    }

    /// Under the menu: the remote host form, the attached host's route, and
    /// the switch while a new location is chosen.
    fn run_location_detail(
        &self,
        chosen: PendingLocation,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let pending = self.resident.pending_location.is_some();
        let body = match (&self.resident.remote, &self.resident.preferences.location) {
            (Some(form), _) if chosen == PendingLocation::Remote => {
                Some(self.remote_form(form, cx))
            }
            (None, RunLocation::Remote(endpoint)) if chosen == PendingLocation::Remote => Some(
                div()
                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                    .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                    .text_color(p::muted())
                    .child(format!(
                        "{} · {}",
                        host_of(&endpoint.url).unwrap_or(endpoint.url.as_str()),
                        self.route_label(endpoint.route)
                    ))
                    .into_any_element(),
            ),
            _ => None,
        };
        let switch = pending.then(|| {
            let (label, enabled) = match chosen {
                PendingLocation::ThisMac => (self.text(T::BackendSwitchToThisMac).to_owned(), true),
                PendingLocation::Remote => {
                    let host = self
                        .remote_form_values(cx)
                        .and_then(|(endpoint, _)| host_of(&endpoint.url).map(str::to_owned))
                        .unwrap_or_default();
                    let label = if host.is_empty() {
                        self.text(T::BackendSwitch).to_owned()
                    } else {
                        self.text_with(T::BackendSwitchTo, &[("host", &host)])
                    };
                    (label, self.remote_check_passed())
                }
            };
            div()
                .mt(px(if body.is_some() { 12.0 } else { 0.0 }))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(self.laid_out_for(
                    vec![SWITCH.into()],
                    backend_button(
                        "run-location-switch",
                        label,
                        None,
                        ControlStyle::Primary,
                        enabled && !self.resident.busy,
                        resident_control!(cx, SWITCH),
                    ),
                ))
                .child(self.laid_out_for(
                    vec![CANCEL.into()],
                    backend_button(
                        "run-location-cancel",
                        self.text(T::CancelButtonLabel),
                        None,
                        ControlStyle::Ghost,
                        true,
                        resident_control!(cx, CANCEL),
                    ),
                ))
        });
        if body.is_none() && switch.is_none() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_col()
                .children(body)
                .children(switch)
                .into_any_element(),
        )
    }

    fn remote_form(&self, form: &RemoteForm, cx: &mut Context<Self>) -> AnyElement {
        let field = |label: &'static str, control: AnyElement| {
            div()
                .mt(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_none()
                        .w(px(FIELD_LABEL_WIDTH))
                        .text_size(px(12.0))
                        .text_color(p::muted())
                        .child(label),
                )
                .child(control)
        };
        let input_box = |input: &Entity<TextInput>, width: f32, cx: &App| {
            input_chrome(input, cx)
                .w(px(width))
                .h(px(28.0))
                .flex()
                .items_center()
                .px(px(10.0))
                .rounded(px(7.0))
                .border_1()
                .border_color(p::card_border())
                .bg(p::control_knob())
                .font_family(p::MONO_FONT)
                .text_size(px(12.0))
                .child(input.clone())
                .into_any_element()
        };
        let segment = |id: &'static str,
                       control: &'static str,
                       label: &'static str,
                       on: bool,
                       cx: &mut Context<Self>| {
            self.laid_out_for(
                vec![control.into()],
                div()
                    .id(id)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(p::focus_ring_style)
                    .px(px(9.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .cursor_pointer()
                    .when(on, |segment| {
                        segment
                            .bg(p::card_bg())
                            .text_color(p::text())
                            .shadow(p::raised_shadows())
                    })
                    .when(!on, |segment| {
                        segment
                            .text_color(p::muted())
                            .hover(|style| style.text_color(p::text()))
                    })
                    .on_click(resident_control!(cx, control))
                    .child(label),
            )
        };
        let routes = div()
            .flex()
            .p(px(2.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::surface_secondary())
            .child(segment(
                "run-location-route-tailscale",
                ROUTE_TAILSCALE,
                self.text(T::BackendRemoteRouteTailscale),
                form.route == RemoteRoute::Tailscale,
                cx,
            ))
            .child(segment(
                "run-location-route-ssh",
                ROUTE_SSH_TUNNEL,
                self.text(T::BackendRemoteRouteSshTunnel),
                form.route == RemoteRoute::SshTunnel,
                cx,
            ))
            .into_any_element();
        let token = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(input_box(&form.token, 200.0, cx))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(p::caption_text())
                    .child(self.text(T::BackendRemoteTokenStored)),
            )
            .into_any_element();
        div()
            .flex()
            .flex_col()
            .child(field(
                self.text(T::BackendRemoteHost),
                input_box(&form.host, 280.0, cx),
            ))
            .child(field(self.text(T::BackendRemoteRoute), routes))
            .child(field(self.text(T::BackendRemoteToken), token))
            .children(self.remote_checks(form, cx))
            .into_any_element()
    }

    fn remote_checks(&self, form: &RemoteForm, cx: &App) -> Option<AnyElement> {
        let row =
            |label: &'static str, mark: Option<AnyElement>, value: SharedString, muted: bool| {
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(p::card_border_alpha(0.3))
                    .py(px(7.0))
                    .text_size(px(BODY_SIZE))
                    .line_height(px(19.0))
                    .child(
                        div()
                            .flex_none()
                            .w(px(LABEL_WIDTH))
                            .text_color(p::muted())
                            .child(label),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .items_start()
                            .gap(px(7.0))
                            .text_color(if muted { p::tree_text() } else { p::text() })
                            .children(mark.map(|mark| div().flex_none().mt(px(2.5)).child(mark)))
                            .child(div().min_w_0().flex_1().child(value)),
                    )
                    .into_any_element()
            };
        let ok = || icon("circle-check", 14.0, p::added()).into_any_element();
        let bad = || icon("circle-x", 14.0, p::error_text()).into_any_element();
        let rows: Vec<AnyElement> = match &form.check {
            RemoteCheckState::Idle => return None,
            RemoteCheckState::Checking => vec![row(
                self.text(T::BackendCheckReachable),
                Some(crate::icons::spinner(13.0, p::muted())),
                self.text(T::BackendCheckChecking).into(),
                true,
            )],
            RemoteCheckState::Failed(error) => vec![row(
                self.text(T::BackendCheckReachable),
                Some(bad()),
                self.text_with(T::BackendCheckFailed, &[("error", error)])
                    .into(),
                false,
            )],
            RemoteCheckState::Done(check) => {
                let host = host_of(form.host.read(cx).content().trim())
                    .unwrap_or_default()
                    .to_owned();
                let local_sessions = self
                    .sessions
                    .read(cx)
                    .backend_tasks()
                    .iter()
                    .filter(|task| task.archived_at.is_none())
                    .count();
                let mut rows = vec![match check.latency_ms {
                    Some(ms) => row(
                        self.text(T::BackendCheckReachable),
                        Some(ok()),
                        self.text_with(T::BackendCheckLatency, &[("ms", &ms.to_string())])
                            .into(),
                        false,
                    ),
                    None => row(
                        self.text(T::BackendCheckReachable),
                        Some(bad()),
                        self.text(T::BackendCheckUnreachable).into(),
                        false,
                    ),
                }];
                if check.latency_ms.is_some() {
                    rows.push(row(
                        self.text(T::BackendCheckAuth),
                        Some(if check.authenticated { ok() } else { bad() }),
                        self.text(if check.authenticated {
                            T::BackendCheckTokenAccepted
                        } else {
                            T::BackendCheckTokenRejected
                        })
                        .into(),
                        false,
                    ));
                    rows.push(row(
                        self.text(T::BackendVersionLabel),
                        Some(if check.compatible { ok() } else { bad() }),
                        self.text_with(
                            if check.compatible {
                                T::BackendCheckVersionCompatible
                            } else {
                                T::BackendCheckVersionIncompatible
                            },
                            &[("version", &version_label(&check.version))],
                        )
                        .into(),
                        false,
                    ));
                    rows.push(row(
                        self.text(T::BackendCheckData),
                        Some(icon("circle-alert", 14.0, p::muted()).into_any_element()),
                        self.text_with(
                            T::BackendCheckDataNote,
                            &[("host", &host), ("count", &local_sessions.to_string())],
                        )
                        .into(),
                        true,
                    ));
                }
                rows
            }
        };
        Some(
            div()
                .mt(px(10.0))
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(p::card_border_alpha(0.3))
                .children(rows)
                .into_any_element(),
        )
    }

    // -- Accessibility ------------------------------------------------------

    pub(in crate::shell) fn append_run_location_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        bounds: crate::accessibility::LogicalRect,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::{Action, Role};

        let chosen = self.chosen_location();
        let menu_open = self.settings_state.settings_menu_open
            == Some(crate::settings_view::SettingsMenu::RunLocation);
        let x = bounds.x;
        let width = bounds.width.max(1.0);
        let y = bounds.y;
        tree.add(
            parent,
            format!("{key}.run-location"),
            Role::ComboBox,
            self.text(T::RunLocationTitle),
            Some(self.run_location_label(chosen)),
            LogicalRect::new(
                x + width - f64::from(CHOICE_WIDTH) - 4.0,
                y + 14.0,
                f64::from(CHOICE_WIDTH),
                32.0,
            ),
            NodeState {
                disabled: self.resident.busy,
                expanded: Some(menu_open),
                ..NodeState::default()
            },
            &[Action::Click, Action::Focus],
            Some(MENU.to_owned()),
        );
        if menu_open {
            let menu = tree.add_container(
                parent,
                format!("{key}.run-location.menu"),
                Role::Menu,
                self.text(T::RunLocationTitle),
                LogicalRect::new(x + width - 216.0, y + 50.0, 212.0, 90.0),
            );
            for (index, (suffix, control, label, location)) in [
                (
                    "this-mac",
                    THIS_MAC,
                    T::BackendLocationThisMac,
                    PendingLocation::ThisMac,
                ),
                (
                    "remote",
                    REMOTE,
                    T::BackendRunRemote,
                    PendingLocation::Remote,
                ),
            ]
            .into_iter()
            .enumerate()
            {
                tree.add(
                    menu,
                    format!("{key}.run-location.option.{suffix}"),
                    Role::MenuItem,
                    self.text(label),
                    None,
                    LogicalRect::new(
                        x + width - 212.0,
                        y + 84.0 + index as f64 * 30.0,
                        204.0,
                        28.0,
                    ),
                    NodeState {
                        selected: chosen == location,
                        ..NodeState::default()
                    },
                    &[Action::Click, Action::Focus],
                    Some(control.to_owned()),
                );
            }
        }
        let mut row_y = y + 72.0;
        if self.resident.remote.is_some() && chosen == PendingLocation::Remote {
            for (index, (suffix, control, label)) in [
                (
                    "route.tailscale",
                    ROUTE_TAILSCALE,
                    T::BackendRemoteRouteTailscale,
                ),
                (
                    "route.ssh-tunnel",
                    ROUTE_SSH_TUNNEL,
                    T::BackendRemoteRouteSshTunnel,
                ),
            ]
            .into_iter()
            .enumerate()
            {
                tree.add_button(
                    parent,
                    format!("{key}.run-location.{suffix}"),
                    self.text(label),
                    LogicalRect::new(x + 96.0 + index as f64 * 96.0, row_y + 36.0, 90.0, 24.0),
                    control,
                    NodeState::default(),
                );
            }
            row_y += 120.0;
        }
        if self.resident.pending_location.is_some() {
            tree.add_button(
                parent,
                format!("{key}.run-location.switch"),
                self.text(T::BackendSwitch),
                LogicalRect::new(x + 16.0, row_y, 160.0, 28.0),
                SWITCH,
                NodeState {
                    disabled: chosen == PendingLocation::Remote && !self.remote_check_passed(),
                    ..NodeState::default()
                },
            );
            tree.add_button(
                parent,
                format!("{key}.run-location.cancel"),
                self.text(T::CancelButtonLabel),
                LogicalRect::new(x + 186.0, row_y, 90.0, 28.0),
                CANCEL,
                NodeState::default(),
            );
        }
    }
}
