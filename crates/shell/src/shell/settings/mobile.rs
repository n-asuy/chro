//! Native desktop phone pairing settings and its asynchronous request bridge.
use super::*;
use crate::mobile_pairing::{MobileAction, MobileRequest, MobileResult, DEVICE_POLL_MS};
use crate::settings_view::{
    settings_page_header, SETTINGS_BUTTON_HEIGHT, SETTINGS_CONTROL_TEXT_SIZE,
    SETTINGS_DESCRIPTION_LINE_HEIGHT, SETTINGS_DESCRIPTION_SIZE, SETTINGS_META_LINE_HEIGHT,
    SETTINGS_META_SIZE, SETTINGS_ROW_PADDING_X, SETTINGS_ROW_PADDING_Y,
    SETTINGS_ROW_TITLE_LINE_HEIGHT, SETTINGS_ROW_TITLE_SIZE, SETTINGS_SECTION_GAP,
    SETTINGS_SECTION_TITLE_LINE_HEIGHT, SETTINGS_SECTION_TITLE_SIZE,
};

/// A pairing code renews only while the window's frames are shown: a
/// minimized, hidden or fully covered window waits until it is seen again.
fn mobile_window_visible(window: &Window) -> bool {
    window.is_visible()
}

// This public destination never includes the local address or a pairing secret.
// Builds without an invitation can only offer Apple's TestFlight installer.
fn install_destination(invite: Option<&'static str>) -> (&'static str, T, T) {
    if let Some(url) = invite.filter(|url| {
        url.strip_prefix("https://testflight.apple.com/join/")
            .is_some_and(|code| !code.is_empty() && code.bytes().all(|b| b.is_ascii_alphanumeric()))
    }) {
        (url, T::MobileInstallChro, T::MobileCopyInvite)
    } else {
        (
            "https://apps.apple.com/app/testflight/id899247664",
            T::MobileInstallTestFlight,
            T::MobileCopyAppStore,
        )
    }
}

const TESTFLIGHT_INVITE: Option<&str> = option_env!("CHRO_TESTFLIGHT_URL");

fn copy_install_link(invite: Option<&'static str>, cx: &mut App) {
    let (url, _, _) = install_destination(invite);
    cx.write_to_clipboard(ClipboardItem::new_string(url.to_owned()));
}

pub(super) fn mobile_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    disabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id.into())
        .focusable()
        .tab_stop(!disabled)
        .focus_visible(p::focus_ring_style)
        .px(px(10.0))
        .h(px(SETTINGS_BUTTON_HEIGHT))
        .max_w_full()
        .overflow_hidden()
        .line_clamp(1)
        .text_ellipsis()
        .flex()
        .items_center()
        .rounded(px(6.0))
        .border_1()
        .border_color(p::card_border())
        .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(p::text())
        .when(disabled, |button| button.opacity(0.45))
        .when(!disabled, |button| {
            button
                .cursor_pointer()
                .hover(|style| style.bg(p::hover()))
                .on_click(on_click)
        })
        .child(label.into())
        .into_any_element()
}

fn mobile_error(heading: impl Into<SharedString>, message: Option<&str>) -> Option<AnyElement> {
    message.map(|message| {
        div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
            .text_color(p::deleted())
            .child(
                div()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(heading.into()),
            )
            .child(
                div()
                    .text_size(px(SETTINGS_META_SIZE))
                    .line_height(px(SETTINGS_META_LINE_HEIGHT))
                    .child(message.to_owned()),
            )
            .into_any_element()
    })
}

/// Paint integer-sized modules with a four-module quiet zone. Generating the
/// matrix locally avoids loading QR markup or a network image in the pane.
fn mobile_qr(url: &str) -> Option<AnyElement> {
    let code = qrcode::QrCode::with_error_correction_level(url, qrcode::EcLevel::M).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    let mut element = canvas(
        move |bounds, _, _| bounds,
        move |_, bounds, window, _| {
            window.paint_quad(gpui::fill(bounds, gpui::rgb(0xffffff)));
            let scale = (f32::from(bounds.size.width) / (width + 8) as f32)
                .floor()
                .max(1.0);
            let inset = (f32::from(bounds.size.width) - scale * width as f32) / 2.0;
            for y in 0..width {
                for x in 0..width {
                    if colors[y * width + x] == qrcode::Color::Dark {
                        let origin = bounds.origin
                            + gpui::point(
                                px(inset + x as f32 * scale),
                                px(inset + y as f32 * scale),
                            );
                        window.paint_quad(gpui::fill(
                            Bounds::new(origin, size(px(scale), px(scale))),
                            gpui::rgb(0x000000),
                        ));
                    }
                }
            }
        },
    )
    .w_full()
    .max_w(px(260.0));
    element.style().aspect_ratio = Some(1.0);
    Some(element.into_any_element())
}

impl ChroShell {
    fn copy_mobile_install_link(&mut self, cx: &mut Context<Self>) {
        copy_install_link(TESTFLIGHT_INVITE, cx);
        self.show_toast(self.text(T::MobileInstallLinkCopied).into(), false, cx);
    }

    fn mobile_request(&self, action: MobileAction) {
        self.api.request_mobile(MobileRequest {
            generation: 0,
            action,
        });
    }

    fn mobile_visible(&self) -> bool {
        self.settings_state.settings_section == crate::settings_view::SettingsSection::Mobile
            && (self.settings_state.settings_modal_open
                || self
                    .workspace
                    .layout
                    .active_tab()
                    .is_some_and(|tab| matches!(tab.kind, TabKind::Settings)))
    }

    pub(in crate::shell) fn ensure_mobile_loaded(&mut self, cx: &mut Context<Self>) {
        if !self.settings_state.mobile_panel.loaded
            && !self.settings_state.mobile_panel.interfaces_loading
            && self.settings_state.mobile_panel.interfaces_error.is_none()
        {
            self.reload_mobile_interfaces(cx);
        }
        if !self.settings_state.mobile_panel.devices_loaded
            && !self.settings_state.mobile_panel.devices_loading
            && self.settings_state.mobile_panel.devices_error.is_none()
        {
            self.reload_mobile_devices(false, cx);
        }
        if self.mobile_visible() && !self.settings_state.mobile_clock_running {
            self.settings_state.mobile_clock_running = true;
            let window_handle = self.window_handle;
            cx.spawn(async move |shell, cx| loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let visible = window_handle
                    .update(cx, |_, window, _| mobile_window_visible(window))
                    .unwrap_or(false);
                let keep_running = shell
                    .update(cx, |shell, cx| {
                        if !shell.mobile_visible() {
                            shell.settings_state.mobile_clock_running = false;
                            return false;
                        }
                        let now = shell.utc_now().timestamp_millis();
                        let active = shell.window_active;
                        if shell.settings_state.mobile_panel.should_renew(now, visible) {
                            shell.generate_mobile_offer(true, cx);
                        }
                        if active
                            && shell.settings_state.mobile_panel.waiting_for_scan(now)
                            && now >= shell.settings_state.mobile_panel.next_device_poll
                        {
                            shell.settings_state.mobile_panel.next_device_poll =
                                now + DEVICE_POLL_MS;
                            shell.reload_mobile_devices(true, cx);
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_running {
                    break;
                }
            })
            .detach();
        }
    }

    pub(in crate::shell) fn reload_mobile_interfaces(&mut self, cx: &mut Context<Self>) {
        if self.settings_state.mobile_panel.interfaces_loading
            || self.settings_state.mobile_panel.address_saving
        {
            return;
        }
        self.settings_state.mobile_panel.interfaces_loading = true;
        self.settings_state.mobile_panel.interfaces_error = None;
        self.mobile_request(MobileAction::Interfaces);
        cx.notify();
    }

    pub(in crate::shell) fn reload_mobile_devices(&mut self, quiet: bool, cx: &mut Context<Self>) {
        if self.settings_state.mobile_panel.devices_loading
            || self.settings_state.mobile_panel.revoking
        {
            return;
        }
        self.settings_state.mobile_panel.devices_loading = true;
        if !quiet {
            self.settings_state.mobile_panel.devices_error = None;
        }
        self.settings_state.mobile_panel.devices_generation = self
            .settings_state
            .mobile_panel
            .devices_generation
            .wrapping_add(1);
        self.api.request_mobile(MobileRequest {
            generation: self.settings_state.mobile_panel.devices_generation,
            action: MobileAction::Devices { quiet },
        });
        cx.notify();
    }

    pub(in crate::shell) fn generate_mobile_offer(
        &mut self,
        renewing: bool,
        cx: &mut Context<Self>,
    ) {
        if super::screen_share::sharing_screen(cx)
            || self.settings_state.mobile_panel.address_saving
            || self.settings_state.mobile_panel.interfaces_loading
        {
            return;
        }
        if let Some(request) = self.settings_state.mobile_panel.begin_offer(renewing) {
            self.api.request_mobile(request);
            cx.notify();
        }
    }

    fn save_mobile_address(
        &mut self,
        preference: backend_protocol::MobileAddressPreference,
        detected: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.settings_state.mobile_panel.address_saving
            || self.settings_state.mobile_panel.interfaces_loading
        {
            return;
        }
        self.settings_state.mobile_panel.address_saving = true;
        self.settings_state.mobile_panel.address_error = None;
        self.mobile_request(MobileAction::SaveAddress {
            preference,
            detected,
        });
        cx.notify();
    }

    pub(in crate::shell) fn apply_mobile_result(
        &mut self,
        result: MobileResult,
        cx: &mut Context<Self>,
    ) {
        let address_saved = matches!(result.request.action, MobileAction::SaveAddress { .. })
            && result.result.is_ok();
        let revoked =
            matches!(result.request.action, MobileAction::Revoke(_)) && result.result.is_ok();
        self.settings_state
            .mobile_panel
            .apply(result, self.utc_now().timestamp_millis());
        if address_saved {
            self.settings_state.mobile_address_dialog = false;
        }
        if revoked {
            self.reload_mobile_devices(true, cx);
        }
        cx.notify();
    }

    pub(in crate::shell) fn confirm_mobile_revoke(&mut self, cx: &mut Context<Self>) {
        if self.settings_state.mobile_panel.revoking {
            return;
        }
        if let Some(device) = self.settings_state.mobile_panel.pending_revoke.clone() {
            Self::stop_sharing_with(device.id, cx);
            self.settings_state.mobile_panel.devices_generation = self
                .settings_state
                .mobile_panel
                .devices_generation
                .wrapping_add(1);
            self.settings_state.mobile_panel.devices_loading = false;
            self.settings_state.mobile_panel.revoking = true;
            self.settings_state.mobile_panel.revoke_error = None;
            self.mobile_request(MobileAction::Revoke(device));
            cx.notify();
        }
    }

    fn select_mobile_address(&mut self, address: String, custom: bool, cx: &mut Context<Self>) {
        if self.settings_state.mobile_panel.address_saving
            || self.settings_state.mobile_panel.interfaces_loading
        {
            return;
        }
        self.settings_state.mobile_address_menu = false;
        let state = &mut self.settings_state.mobile_panel;
        if state.selected_address() == Some(&address) {
            return;
        }
        if custom || state.preference.selected_custom_address.is_some() {
            let mut preference = state.preference.clone();
            preference.selected_custom_address = custom.then_some(address.clone());
            let detected = if custom {
                state.detected.clone()
            } else {
                Some(address)
            };
            self.save_mobile_address(preference, detected, cx);
        } else {
            state.drop_offer();
            state.detected = Some(address);
            cx.notify();
        }
    }

    pub(in crate::shell) fn add_mobile_address(&mut self, cx: &mut Context<Self>) {
        let address = self
            .settings_state
            .mobile_address_input
            .read(cx)
            .content()
            .trim()
            .to_owned();
        if address.is_empty() {
            return;
        }
        let mut preference = self.settings_state.mobile_panel.preference.clone();
        if !preference.custom_addresses.contains(&address) {
            preference.custom_addresses.push(address.clone());
        }
        preference.selected_custom_address = Some(address);
        self.save_mobile_address(
            preference,
            self.settings_state.mobile_panel.detected.clone(),
            cx,
        );
    }

    fn remove_mobile_address(&mut self, address: &str, cx: &mut Context<Self>) {
        let mut preference = self.settings_state.mobile_panel.preference.clone();
        preference.custom_addresses.retain(|saved| saved != address);
        if preference.selected_custom_address.as_deref() == Some(address) {
            preference.selected_custom_address = None;
        }
        self.save_mobile_address(
            preference,
            self.settings_state.mobile_panel.detected.clone(),
            cx,
        );
    }

    pub(in crate::shell) fn mobile_panel_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.settings_state.mobile_panel;
        let now = self.utc_now().timestamp_millis();
        let busy = state.address_saving || state.interfaces_loading;
        let selected_label = match state.selected_address() {
            Some(address) if state.preference.selected_custom_address.is_some() => {
                self.text_with(T::MobileAddressCustomOption, &[("address", address)])
            }
            Some(address) => state
                .addresses
                .iter()
                .find(|entry| entry.address == address)
                .map(|entry| format!("{} ({})", entry.address, entry.label))
                .unwrap_or_else(|| address.to_owned()),
            None => self.text(T::MobileAddressNone).to_owned(),
        };
        let mut address = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                            .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(p::text())
                            .child(self.text(T::MobileAddressTitle)),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                            .text_color(p::muted())
                            .child(self.text(T::MobileAddressDescription)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(mobile_button(
                        "mobile-address-picker",
                        selected_label,
                        busy,
                        cx.surface_listener(|shell, _, _, cx| {
                            shell.settings_state.mobile_address_menu =
                                !shell.settings_state.mobile_address_menu;
                            cx.notify();
                        }),
                    ))
                    .child(mobile_button(
                        "mobile-address-refresh",
                        self.text(T::MobileAddressRefresh),
                        busy,
                        cx.surface_listener(|shell, _, _, cx| shell.reload_mobile_interfaces(cx)),
                    )),
            );
        if state.interfaces_loading {
            address = address.child(
                div()
                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                    .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                    .text_color(p::muted())
                    .child(self.text(T::MobileAddressLoading)),
            );
        }
        if state.loaded && state.addresses.is_empty() {
            address = address.child(
                div()
                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                    .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                    .text_color(p::muted())
                    .child(self.text(T::MobileAddressEmpty)),
            );
        }
        if self.settings_state.mobile_address_menu {
            let mut menu = div()
                .occlude()
                .p(px(8.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(p::card_border())
                .flex()
                .flex_col()
                .gap(px(6.0));
            for (index, entry) in state.addresses.iter().enumerate() {
                let picked = entry.address.clone();
                let label = format!(
                    "{}{} ({})",
                    if state.selected_address() == Some(&entry.address) {
                        "✓ "
                    } else {
                        ""
                    },
                    entry.address,
                    entry.label
                );
                menu = menu.child(mobile_button(
                    format!("mobile-address-{index}"),
                    label,
                    busy,
                    cx.surface_listener(move |shell, _, _, cx| {
                        shell.select_mobile_address(picked.clone(), false, cx)
                    }),
                ));
            }
            if !state.preference.custom_addresses.is_empty() {
                menu = menu.child(
                    div()
                        .px(px(4.0))
                        .pt(px(2.0))
                        .text_size(px(SETTINGS_META_SIZE))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p::muted())
                        .child(self.text(T::MobileAddressCustomSection)),
                );
            }
            for (index, entry) in state.preference.custom_addresses.iter().enumerate() {
                let picked = entry.clone();
                let removed = entry.clone();
                menu = menu.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(mobile_button(
                            format!("mobile-custom-{index}"),
                            self.text_with(T::MobileAddressCustomOption, &[("address", entry)]),
                            busy,
                            cx.surface_listener(move |shell, _, _, cx| {
                                shell.select_mobile_address(picked.clone(), true, cx)
                            }),
                        ))
                        .child(mobile_button(
                            format!("mobile-remove-{index}"),
                            self.text_with(T::MobileAddressRemoveCustom, &[("address", entry)]),
                            busy,
                            cx.surface_listener(move |shell, _, _, cx| {
                                shell.remove_mobile_address(&removed, cx)
                            }),
                        )),
                );
            }
            menu = menu.child(mobile_button(
                "mobile-add-address",
                self.text(T::MobileAddressAddCustom),
                busy,
                cx.surface_listener(|shell, _, window, cx| {
                    shell.settings_state.mobile_address_menu = false;
                    shell.settings_state.mobile_address_dialog = true;
                    shell.settings_state.mobile_panel.address_error = None;
                    shell
                        .settings_state
                        .mobile_address_input
                        .update(cx, |input, cx| input.set_content("", cx));
                    shell
                        .settings_state
                        .mobile_address_input
                        .read(cx)
                        .focus_handle()
                        .focus(window, cx);
                    cx.notify();
                }),
            ));
            address = address.child(menu);
        }
        if self.settings_state.mobile_address_dialog {
            address = address.child(
                div()
                    .occlude()
                    .p(px(12.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(p::blue())
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                            .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(p::text())
                            .child(self.text(T::MobileCustomAddressTitle)),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                            .text_color(p::muted())
                            .child(self.text(T::MobileCustomAddressDescription)),
                    )
                    .child(
                        text_field(self.settings_state.mobile_address_input.clone(), cx)
                            .text_size(px(SETTINGS_CONTROL_TEXT_SIZE)),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_META_SIZE))
                            .line_height(px(SETTINGS_META_LINE_HEIGHT))
                            .text_color(p::muted())
                            .child(self.text(T::MobileCustomAddressHint)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(mobile_button(
                                "mobile-address-save",
                                self.text(T::MobileCustomAddressUse),
                                busy || self
                                    .settings_state
                                    .mobile_address_input
                                    .read(cx)
                                    .content()
                                    .trim()
                                    .is_empty(),
                                cx.surface_listener(|shell, _, _, cx| shell.add_mobile_address(cx)),
                            ))
                            .child(mobile_button(
                                "mobile-address-cancel",
                                self.text(T::MobileCustomAddressCancel),
                                busy,
                                cx.surface_listener(|shell, _, _, cx| {
                                    shell.settings_state.mobile_address_dialog = false;
                                    cx.notify();
                                }),
                            )),
                    ),
            );
        }
        address = address
            .children(mobile_error(
                self.text(T::MobileAddressLoadError),
                state.interfaces_error.as_deref(),
            ))
            .children(mobile_error(
                self.text(T::MobileAddressSaveError),
                state.address_error.as_deref(),
            ));
        // Never render pairing credentials while another device can see the screen,
        // including in other windows or when a previous offer finishes late.
        let sharing = super::screen_share::sharing_screen(cx);
        let mut offer = div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(div().flex().child(mobile_button(
                "mobile-generate",
                if state.offer.is_some() {
                    self.text(T::MobileRegenerate)
                } else {
                    self.text(T::MobileGenerate)
                },
                sharing || busy || state.generating || state.selected_address().is_none(),
                cx.surface_listener(|shell, _, _, cx| shell.generate_mobile_offer(false, cx)),
            )))
            .when(state.generating, |view| {
                view.child(
                    div()
                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                        .text_color(p::muted())
                        .child(self.text(T::LoadingMessage)),
                )
            })
            .children(mobile_error(
                self.text(T::MobileOfferError),
                state.offer_error.as_deref(),
            ));
        if let Some(current) = state.offer.as_ref().filter(|_| !sharing) {
            if state.expired(now) {
                offer = offer.child(
                    div()
                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                        .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                        .text_color(p::muted())
                        .child(self.text(T::MobileQrExpired)),
                );
            } else {
                offer = offer.child(
                    div()
                        .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                        .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p::text())
                        .child(self.text(T::MobileQrReady)),
                );
                if let Some(qr) = mobile_qr(&current.pairing_url) {
                    offer = offer.child(qr);
                } else {
                    offer = offer.child(
                        div()
                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                            .text_color(p::error_text())
                            .child(self.text(T::MobileQrRenderFailed)),
                    );
                }
                let url = current.pairing_url.clone();
                offer = offer
                    .child(
                        div()
                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                            .child(self.text(T::MobileQrInstructions)),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                            .text_color(p::muted())
                            .child(self.text(T::MobileQrRefreshNote)),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                            .child(format!(
                                "{}: {}",
                                self.text(T::MobileEndpointLabel),
                                current.endpoint
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                            .text_color(p::muted())
                            .child(self.text(T::MobileCopyLinkLabel)),
                    )
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .font_family(p::MONO_FONT)
                            .text_size(px(SETTINGS_META_SIZE))
                            .line_height(px(SETTINGS_META_LINE_HEIGHT))
                            .text_color(p::muted())
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(current.pairing_url.clone()),
                    )
                    .child(div().flex().child(mobile_button(
                        "mobile-copy",
                        if state.copied_until > now {
                            self.text(T::MobileCopyLinkDone)
                        } else {
                            self.text(T::MobileCopyLink)
                        },
                        false,
                        cx.surface_listener(move |shell, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                            shell.settings_state.mobile_panel.copied_until =
                                shell.utc_now().timestamp_millis() + 2_000;
                            cx.notify();
                        }),
                    )));
            }
        }
        let mut devices = div().flex().flex_col();
        let mut has_device_rows = false;
        if !state.devices_loaded && state.devices_loading {
            has_device_rows = true;
            devices = devices.child(
                div()
                    .px(px(SETTINGS_ROW_PADDING_X))
                    .py(px(SETTINGS_ROW_PADDING_Y))
                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                    .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                    .text_color(p::muted())
                    .child(self.text(T::MobileDevicesLoading)),
            );
        }
        if state.devices_loaded && state.devices.is_empty() {
            has_device_rows = true;
            devices = devices.child(
                div()
                    .px(px(SETTINGS_ROW_PADDING_X))
                    .py(px(SETTINGS_ROW_PADDING_Y))
                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                    .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                    .text_color(p::muted())
                    .child(self.text(if state.offer.is_some() && !state.expired(now) {
                        T::MobileDevicesEmptyWithCode
                    } else {
                        T::MobileDevicesEmpty
                    })),
            );
        }
        for (index, device) in state.devices.iter().enumerate() {
            has_device_rows = true;
            let target = device.clone();
            let date = i64::try_from(device.paired_at)
                .ok()
                .and_then(chrono::DateTime::from_timestamp_millis)
                .map(|date| match self.locale() {
                    Locale::En => date
                        .with_timezone(&chrono::Local)
                        .format("%b %-d, %Y")
                        .to_string(),
                    Locale::Ja => date
                        .with_timezone(&chrono::Local)
                        .format("%Y年%-m月%-d日")
                        .to_string(),
                })
                .unwrap_or_default();
            devices = devices.child(
                div()
                    .px(px(SETTINGS_ROW_PADDING_X))
                    .py(px(11.0))
                    .when(index > 0, |row| {
                        row.border_t_1().border_color(p::card_border_alpha(0.3))
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                                    .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(p::text())
                                    .child(device.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                    .line_height(px(16.0))
                                    .text_color(p::muted())
                                    .child(
                                        self.text_with(T::MobileDevicePairedOn, &[("date", &date)]),
                                    ),
                            ),
                    )
                    .children(self.screen_share_control(device, index, cx))
                    .child(mobile_button(
                        format!("mobile-revoke-{index}"),
                        self.text(T::MobileDeviceRevoke),
                        state.revoking,
                        cx.surface_listener(move |shell, _, _, cx| {
                            shell.settings_state.mobile_panel.pending_revoke = Some(target.clone());
                            shell.settings_state.mobile_panel.revoke_error = None;
                            cx.notify();
                        }),
                    )),
            );
        }
        if state.devices_error.is_some()
            || state.revoke_error.is_some()
            || state.pending_revoke.is_some()
        {
            let mut notices = div()
                .px(px(SETTINGS_ROW_PADDING_X))
                .py(px(12.0))
                .when(has_device_rows, |footer| {
                    footer.border_t_1().border_color(p::card_border_alpha(0.3))
                })
                .flex()
                .flex_col()
                .gap(px(10.0))
                .children(mobile_error(
                    self.text(T::MobileDevicesLoadError),
                    state.devices_error.as_deref(),
                ))
                .children(mobile_error(
                    self.text_with(
                        T::MobileRevokeError,
                        &[(
                            "name",
                            state.revoke_error_name.as_deref().unwrap_or_default(),
                        )],
                    ),
                    state.revoke_error.as_deref(),
                ));
            if let Some(device) = &state.pending_revoke {
                notices = notices.child(
                    div()
                        .occlude()
                        .p(px(12.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(p::deleted())
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                                .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p::text())
                                .child(self.text_with(
                                    T::MobileRevokeConfirmTitle,
                                    &[("name", &device.name)],
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                .text_color(p::muted())
                                .child(self.text(T::MobileRevokeConfirmDescription)),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(8.0))
                                .child(mobile_button(
                                    "mobile-revoke-confirm",
                                    self.text(T::MobileDeviceRevoke),
                                    state.revoking,
                                    cx.surface_listener(|shell, _, _, cx| {
                                        shell.confirm_mobile_revoke(cx)
                                    }),
                                ))
                                .child(mobile_button(
                                    "mobile-revoke-cancel",
                                    self.text(T::MobileRevokeCancel),
                                    state.revoking,
                                    cx.surface_listener(|shell, _, _, cx| {
                                        shell.settings_state.mobile_panel.pending_revoke = None;
                                        cx.notify();
                                    }),
                                )),
                        ),
                );
            }
            devices = devices.child(notices);
        }
        let devices_section = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .px(px(2.0))
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(SETTINGS_SECTION_TITLE_SIZE))
                                    .line_height(px(SETTINGS_SECTION_TITLE_LINE_HEIGHT))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(p::text())
                                    .child(self.text(T::MobileDevicesTitle)),
                            )
                            .child(
                                div()
                                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                    .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                    .text_color(p::muted())
                                    .child(self.text(T::MobileDevicesDescription)),
                            ),
                    )
                    .child(mobile_button(
                        "mobile-devices-refresh",
                        self.text(if state.devices_error.is_some() {
                            T::MobileDevicesRetry
                        } else {
                            T::ReloadButton
                        }),
                        state.devices_loading || state.revoking,
                        cx.surface_listener(|shell, _, _, cx| {
                            shell.reload_mobile_devices(false, cx)
                        }),
                    )),
            )
            .child(settings_card().overflow_hidden().child(devices));
        let (url, description, action) = install_destination(TESTFLIGHT_INVITE);
        let show_install_qr =
            self.mobile_visible() && (state.offer.is_none() || state.expired(now));
        let install = settings_card()
            .p(px(SETTINGS_ROW_PADDING_X))
            .flex()
            .items_center()
            .gap(px(16.0))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(settings_section(
                        self.text(T::MobileInstallTitle),
                        Some(self.text(if show_install_qr {
                            description
                        } else {
                            T::MobileInstallWhilePairing
                        })),
                    ))
                    .child(div().flex().child(mobile_button(
                        "mobile-install",
                        self.text(action),
                        false,
                        cx.surface_listener(|shell, _, _, cx| shell.copy_mobile_install_link(cx)),
                    ))),
            )
            .when(show_install_qr, |card| {
                card.when_some(mobile_qr(url), |card, qr| {
                    card.child(div().w(px(132.0)).flex_none().child(qr))
                })
            });
        let root = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(SETTINGS_SECTION_GAP))
            .child(settings_page_header(
                self.text(T::MobileSettingsTitle),
                Some(self.text(T::MobileSettingsDescription).into()),
            ))
            .child(install)
            .child(
                settings_section(
                    self.text(T::MobilePairTitle),
                    Some(self.text(T::MobilePairDescription)),
                )
                .child(
                    settings_card()
                        .p(px(SETTINGS_ROW_PADDING_X))
                        .flex()
                        .flex_col()
                        .gap(px(14.0))
                        .child(address)
                        .child(offer),
                ),
            )
            .child(devices_section);
        // Windows asks before a firewall lets the phone reach the listener.
        let root = if self.platform() != ui_core::host::Platform::Windows {
            root
        } else {
            let port = state
                .offer
                .as_ref()
                .and_then(|offer| url::Url::parse(&offer.endpoint).ok())
                .and_then(|url| url.port());
            root.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                    .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(p::text())
                            .child(self.text(T::MobileFirewallTitle)),
                    )
                    .child(div().text_color(p::muted()).child(match port {
                        Some(port) => self.text_with(
                            T::MobileFirewallDescriptionWithPort,
                            &[("port", &port.to_string())],
                        ),
                        None => self.text(T::MobileFirewallDescription).to_owned(),
                    })),
            )
        };
        root.into_any_element()
    }
}

impl ChroShell {
    pub(in crate::shell) fn append_mobile_settings_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        bounds: crate::accessibility::LogicalRect,
        cx: &gpui::App,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::Role;
        let state = &self.settings_state.mobile_panel;
        let mut y = bounds.y;
        let mut button = |name: String, label: String, disabled: bool| {
            tree.add_button(
                parent,
                format!("{key}.mobile.{name}"),
                label,
                LogicalRect::new(bounds.x, y, bounds.width, 30.0),
                format!("settings.mobile.{name}"),
                NodeState {
                    disabled,
                    ..Default::default()
                },
            );
            y += 34.0;
        };
        let busy = state.address_saving || state.interfaces_loading;
        let (_, _, action) = install_destination(TESTFLIGHT_INVITE);
        button("install".into(), self.text(action).into(), false);
        button(
            "address-refresh".into(),
            self.text(T::MobileAddressRefresh).into(),
            busy,
        );
        button(
            "address-picker".into(),
            state
                .selected_address()
                .unwrap_or(self.text(T::MobileAddressNone))
                .into(),
            busy,
        );
        if self.settings_state.mobile_address_menu {
            for (index, address) in state.addresses.iter().enumerate() {
                button(
                    format!("address:{index}"),
                    format!("{} ({})", address.address, address.label),
                    busy,
                );
            }
            for (index, address) in state.preference.custom_addresses.iter().enumerate() {
                button(
                    format!("custom:{index}"),
                    self.text_with(T::MobileAddressCustomOption, &[("address", address)]),
                    busy,
                );
                button(
                    format!("remove:{index}"),
                    self.text_with(T::MobileAddressRemoveCustom, &[("address", address)]),
                    busy,
                );
            }
            button(
                "add-address".into(),
                self.text(T::MobileAddressAddCustom).into(),
                busy,
            );
        }
        button(
            "generate".into(),
            self.text(if state.offer.is_some() {
                T::MobileRegenerate
            } else {
                T::MobileGenerate
            })
            .into(),
            busy || state.generating || state.selected_address().is_none(),
        );
        if state.offer.is_some() && !state.expired(self.utc_now().timestamp_millis()) {
            button("copy".into(), self.text(T::MobileCopyLink).into(), false);
        }
        button(
            "devices-refresh".into(),
            self.text(T::MobileDevicesRetry).into(),
            state.devices_loading || state.revoking,
        );
        for (index, device) in state.devices.iter().enumerate() {
            button(
                format!("revoke:{index}"),
                self.text_with(T::MobileDeviceRevokeLabel, &[("name", &device.name)]),
                state.revoking,
            );
        }
        if let Some(device) = &state.pending_revoke {
            button(
                "revoke-confirm".into(),
                self.text_with(T::MobileRevokeConfirmTitle, &[("name", &device.name)]),
                state.revoking,
            );
            button(
                "revoke-cancel".into(),
                self.text(T::MobileRevokeCancel).into(),
                state.revoking,
            );
        }
        if self.settings_state.mobile_address_dialog {
            button(
                "address-save".into(),
                self.text(T::MobileCustomAddressUse).into(),
                busy || self
                    .settings_state
                    .mobile_address_input
                    .read(cx)
                    .content()
                    .trim()
                    .is_empty(),
            );
            button(
                "address-cancel".into(),
                self.text(T::MobileCustomAddressCancel).into(),
                busy,
            );
            tree.add_text_input(
                parent,
                format!("{key}.mobile.address-input"),
                self.text(T::MobileCustomAddressLabel),
                self.settings_state.mobile_address_input.read(cx).content(),
                false,
                LogicalRect::new(bounds.x, y, bounds.width, 32.0),
                "settings.mobile.address-input",
                busy,
            );
        }
        for (index, message) in [
            state.interfaces_error.as_deref(),
            state.address_error.as_deref(),
            state.offer_error.as_deref(),
            state.devices_error.as_deref(),
            state.revoke_error.as_deref(),
        ]
        .into_iter()
        .flatten()
        .enumerate()
        {
            tree.add(
                parent,
                format!("{key}.mobile.error-{index}"),
                Role::Alert,
                message,
                None,
                bounds,
                NodeState::default(),
                &[],
                None,
            );
        }
    }

    pub(in crate::shell) fn dispatch_mobile_accessibility(
        &mut self,
        event: &crate::accessibility::AccessibilityAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use accesskit::Action;
        let control = event.control.trim_start_matches("settings.mobile.");
        let click = event.action == Action::Click;
        let busy = self.settings_state.mobile_panel.address_saving
            || self.settings_state.mobile_panel.interfaces_loading;
        match control {
            "install" if click => self.copy_mobile_install_link(cx),
            "address-input" => {
                if !busy && event.action == Action::SetValue {
                    if let Some(value) = &event.value {
                        self.settings_state
                            .mobile_address_input
                            .update(cx, |input, cx| input.set_content(value.clone(), cx));
                    }
                }
                self.settings_state
                    .mobile_address_input
                    .read(cx)
                    .focus_handle()
                    .focus(window, cx);
            }
            "address-refresh" if click => self.reload_mobile_interfaces(cx),
            "devices-refresh" if click => self.reload_mobile_devices(false, cx),
            "address-picker" if click && !busy => {
                self.settings_state.mobile_address_menu = !self.settings_state.mobile_address_menu
            }
            "add-address" if click && !busy => {
                self.settings_state.mobile_address_menu = false;
                self.settings_state.mobile_address_dialog = true;
                self.settings_state.mobile_panel.address_error = None;
                self.settings_state
                    .mobile_address_input
                    .update(cx, |input, cx| input.set_content("", cx));
                self.settings_state
                    .mobile_address_input
                    .read(cx)
                    .focus_handle()
                    .focus(window, cx);
            }
            "address-save" if click => self.add_mobile_address(cx),
            "address-cancel" if click && !busy => self.settings_state.mobile_address_dialog = false,
            "generate" if click => self.generate_mobile_offer(false, cx),
            "copy" if click => {
                if !self
                    .settings_state
                    .mobile_panel
                    .expired(self.utc_now().timestamp_millis())
                {
                    if let Some(offer) = &self.settings_state.mobile_panel.offer {
                        cx.write_to_clipboard(ClipboardItem::new_string(offer.pairing_url.clone()));
                        self.settings_state.mobile_panel.copied_until =
                            self.utc_now().timestamp_millis() + 2_000;
                    }
                }
            }
            "revoke-confirm" if click => self.confirm_mobile_revoke(cx),
            "revoke-cancel" if click && !self.settings_state.mobile_panel.revoking => {
                self.settings_state.mobile_panel.pending_revoke = None
            }
            control if click && !busy && control.starts_with("address:") => {
                if let Some(entry) = control
                    .strip_prefix("address:")
                    .and_then(|index| index.parse::<usize>().ok())
                    .and_then(|index| self.settings_state.mobile_panel.addresses.get(index))
                {
                    self.select_mobile_address(entry.address.clone(), false, cx);
                }
            }
            control
                if click
                    && !busy
                    && (control.starts_with("custom:") || control.starts_with("remove:")) =>
            {
                if let Some(address) = control
                    .split_once(':')
                    .and_then(|(_, index)| index.parse::<usize>().ok())
                    .and_then(|index| {
                        self.settings_state
                            .mobile_panel
                            .preference
                            .custom_addresses
                            .get(index)
                    })
                    .cloned()
                {
                    if control.starts_with("remove:") {
                        self.remove_mobile_address(&address, cx);
                    } else {
                        self.select_mobile_address(address, true, cx);
                    }
                }
            }
            control
                if click
                    && !self.settings_state.mobile_panel.revoking
                    && control.starts_with("revoke:") =>
            {
                if let Some(device) = control
                    .strip_prefix("revoke:")
                    .and_then(|index| index.parse::<usize>().ok())
                    .and_then(|index| self.settings_state.mobile_panel.devices.get(index))
                {
                    self.settings_state.mobile_panel.pending_revoke = Some(device.clone());
                }
            }
            _ => {}
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_install_uses_the_public_invitation_for_both_qr_and_button() {
        let link = "https://testflight.apple.com/join/AbCd1234";
        let (url, hint, button) = install_destination(Some(link));
        assert_eq!(url, link);
        assert_eq!(hint, T::MobileInstallChro);
        assert_eq!(button, T::MobileCopyInvite);
        assert!(mobile_qr(url).is_some());
    }

    #[gpui::test]
    fn mobile_install_copies_only_the_public_qr_destination(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            for invite in [
                Some("https://testflight.apple.com/join/AbCd1234"),
                Some("chro://pair/example"),
                None,
            ] {
                copy_install_link(invite, cx);
                let copied = cx.read_from_clipboard().and_then(|item| item.text());
                assert_eq!(copied.as_deref(), Some(install_destination(invite).0));
            }
        });
    }

    #[test]
    fn mobile_install_never_presents_a_pairing_or_non_apple_url_as_an_invite() {
        for link in [
            None,
            Some("chro://pair/example"),
            Some("https://testflight.apple.com/join/"),
            Some("https://testflight.apple.com/join/abc?address=local"),
            Some("https://testflight.apple.com.example.org/join/abc"),
        ] {
            let (url, hint, button) = install_destination(link);
            assert_eq!(url, "https://apps.apple.com/app/testflight/id899247664");
            assert_eq!(hint, T::MobileInstallTestFlight);
            assert_eq!(button, T::MobileCopyAppStore);
        }
    }
}
