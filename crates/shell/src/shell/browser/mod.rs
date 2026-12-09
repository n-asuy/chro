//! Browser tab state, rendering, and input forwarding.

mod protocol;

pub(super) use protocol::*;

use super::*;

impl ChroShell {
    pub(super) fn ensure_browser_sessions(&mut self, cx: &mut Context<Self>) {
        let tabs = self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .filter_map(|tab| match &tab.kind {
                TabKind::Browser { browser_id, url } => Some((tab.id, *browser_id, url.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        for (tab_id, browser_id, initial_url) in tabs {
            if browser_id.is_none() {
                self.workspace.layout.set_tab_kind(
                    tab_id,
                    TabKind::Browser {
                        browser_id: Some(BrowserViewId::new()),
                        url: initial_url.clone(),
                    },
                );
            }
            if self.browser_sessions.contains_key(&tab_id) {
                continue;
            }
            let initial_url = normalize_browser_url(initial_url.as_deref().unwrap_or_default());
            let address_input = crate::input_chrome::build_text_input(cx, "Enter URL…");
            let shell = cx.entity();
            address_input.update(cx, |input, cx| {
                if initial_url != "about:blank" {
                    input.set_content(initial_url.clone(), cx);
                }
                input.set_on_submit(move |address, _window, cx| {
                    let address = address.to_string();
                    shell.update(cx, |shell, cx| shell.navigate_browser(tab_id, &address, cx));
                });
            });
            self.browser_sessions.insert(
                tab_id,
                BrowserPaneSession {
                    address_input,
                    native_view: crate::surface_slot::SurfaceSlot::new(),
                    history: vec![initial_url],
                    cursor: 0,
                    last_error: None,
                },
            );
        }
    }
}

impl ChroShell {
    pub(super) fn ensure_cdp_browser_sessions(&mut self, cx: &mut Context<Self>) {
        let tabs = self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .filter_map(|tab| match &tab.kind {
                TabKind::CdpBrowser { browser_id, url } => Some((tab.id, *browser_id, url.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        let live = tabs
            .iter()
            .map(|(tab_id, _, _)| *tab_id)
            .collect::<HashSet<_>>();
        self.cdp_browser_sessions
            .retain(|tab_id, _| live.contains(tab_id));
        for (tab_id, browser_id, initial_url) in tabs {
            if browser_id.is_none() {
                self.workspace.layout.set_tab_kind(
                    tab_id,
                    TabKind::CdpBrowser {
                        browser_id: Some(BrowserViewId::new()),
                        url: initial_url.clone(),
                    },
                );
            }
            if self.cdp_browser_sessions.contains_key(&tab_id) {
                continue;
            }
            let initial_url = initial_url
                .as_deref()
                .map(normalize_browser_url)
                .filter(|url| url != "about:blank");
            let address_input = crate::input_chrome::build_text_input(cx, "Enter URL…");
            let shell = cx.entity();
            let address_editing = Rc::new(Cell::new(false));
            let address_syncing = Rc::new(Cell::new(false));
            address_input.update(cx, |input, cx| {
                if let Some(initial_url) = &initial_url {
                    input.set_content(initial_url.clone(), cx);
                }
                let editing = address_editing.clone();
                let syncing = address_syncing.clone();
                input.set_on_change(move |_address, _window, _cx| {
                    if !syncing.get() {
                        editing.set(true);
                    }
                });
                let editing = address_editing.clone();
                input.set_on_submit(move |address, _window, cx| {
                    editing.set(false);
                    shell.update(cx, |shell, cx| {
                        shell.navigate_cdp_browser(tab_id, address.as_ref(), cx)
                    });
                });
            });
            let headless = true;
            self.cdp_browser_sessions.insert(
                tab_id,
                CdpBrowserPaneSession {
                    address_input,
                    address_editing,
                    address_syncing,
                    launch_url: initial_url,
                    headless,
                    restart_nonce: 0,
                    status: CdpBrowserStatus {
                        state: CdpBrowserConnectionState::Connecting,
                        error: None,
                        page: None,
                        tabs: Vec::new(),
                        headless,
                    },
                    frame: None,
                    frame_dimensions: None,
                    frame_metadata: None,
                    bounds: Rc::new(RefCell::new(None)),
                    last_viewport: Rc::new(RefCell::new(None)),
                    focus: cx.focus_handle(),
                },
            );
        }
        self.sync_cdp_browser_desired();
    }

    pub(super) fn sync_cdp_browser_desired(&self) {
        let desired = self
            .cdp_browser_sessions
            .iter()
            .map(|(tab_id, session)| {
                (
                    tab_id.0,
                    CdpBrowserSpec {
                        initial_url: session.launch_url.clone(),
                        headless: session.headless,
                        restart_nonce: session.restart_nonce,
                    },
                )
            })
            .collect();
        self.api.sync_cdp_browser_sessions(desired);
    }

    pub(super) fn send_cdp_browser_command(
        &self,
        tab_id: TabId,
        command: backend_protocol::BrowserInboundFrame,
    ) {
        if self
            .cdp_browser_sessions
            .get(&tab_id)
            .is_none_or(|session| session.status.state != CdpBrowserConnectionState::Open)
        {
            return;
        }
        self.api.request_cdp_browser_command(tab_id.0, command);
    }

    pub(super) fn handle_cdp_browser_mouse_down(
        &mut self,
        tab_id: TabId,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.cdp_browser_sessions.get(&tab_id) else {
            return;
        };
        let Some((x, y)) = cdp_browser_page_coordinates(
            event.position,
            *session.bounds.borrow(),
            session.frame_dimensions,
            session.frame_metadata.as_ref(),
        ) else {
            return;
        };
        session.focus.focus(window, cx);
        let button = match event.button {
            MouseButton::Left => "left",
            MouseButton::Middle => "middle",
            MouseButton::Right => "right",
            MouseButton::Navigate(_) => return,
        };
        self.send_cdp_browser_command(
            tab_id,
            backend_protocol::BrowserInboundFrame::Click {
                x,
                y,
                button: Some(button.into()),
                clicks: Some(event.click_count.max(1).min(u32::MAX as usize) as u32),
            },
        );
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(super) fn handle_cdp_browser_scroll(
        &mut self,
        tab_id: TabId,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.cdp_browser_sessions.get(&tab_id) else {
            return;
        };
        let Some((x, y)) = cdp_browser_page_coordinates(
            event.position,
            *session.bounds.borrow(),
            session.frame_dimensions,
            session.frame_metadata.as_ref(),
        ) else {
            return;
        };
        let delta = event.delta.pixel_delta(px(20.0));
        self.send_cdp_browser_command(
            tab_id,
            backend_protocol::BrowserInboundFrame::Scroll {
                x,
                y,
                // GPUI scroll offsets move the document in the opposite
                // direction from DOM WheelEvent deltas expected by CDP.
                dx: -f64::from(f32::from(delta.x)),
                dy: -f64::from(f32::from(delta.y)),
            },
        );
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(super) fn handle_cdp_browser_key_down(
        &mut self,
        tab_id: TabId,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) =
            cdp_browser_key_name(&event.keystroke.key, event.keystroke.key_char.as_deref())
        else {
            return;
        };
        let modifiers = cdp_browser_modifier_bits(event.keystroke.modifiers);
        self.send_cdp_browser_command(
            tab_id,
            backend_protocol::BrowserInboundFrame::Key {
                key,
                modifiers: Some(modifiers),
            },
        );
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(super) fn navigate_cdp_browser(
        &mut self,
        tab_id: TabId,
        raw: &str,
        cx: &mut Context<Self>,
    ) {
        let url = normalize_browser_url(raw);
        let Some(session) = self.cdp_browser_sessions.get(&tab_id) else {
            return;
        };
        // TextInput invokes on_submit from inside its own entity update. A
        // synchronous set_content here would re-enter that entity and abort
        // the process in GPUI, so normalize the visible address next frame.
        let address_input = session.address_input.clone();
        let address_syncing = session.address_syncing.clone();
        let normalized_address = url.clone();
        cx.defer(move |cx| {
            address_syncing.set(true);
            address_input.update(cx, |input, cx| input.set_content(normalized_address, cx));
            address_syncing.set(false);
        });
        self.update_cdp_browser_tab_url(tab_id, url.clone());
        self.send_cdp_browser_command(
            tab_id,
            backend_protocol::BrowserInboundFrame::Navigate { url },
        );
        self.persist_workspace_ui();
        cx.notify();
    }

    pub(super) fn update_cdp_browser_tab_url(&mut self, tab_id: TabId, url: String) -> bool {
        let browser_id = self.workspace.layout.tab(tab_id).and_then(|tab| {
            let TabKind::CdpBrowser { browser_id, .. } = tab.kind else {
                return None;
            };
            browser_id
        });
        self.workspace.layout.set_tab_kind(
            tab_id,
            TabKind::CdpBrowser {
                browser_id: browser_id.or_else(|| Some(BrowserViewId::new())),
                url: Some(url),
            },
        )
    }

    pub(super) fn toggle_cdp_browser_headless(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        let Some(session) = self.cdp_browser_sessions.get_mut(&tab_id) else {
            return;
        };
        session.headless = !session.headless;
        session.launch_url = session
            .status
            .page
            .as_ref()
            .map(|page| page.url.clone())
            .filter(|url| !url.starts_with("about:"));
        session.restart_nonce = session.restart_nonce.wrapping_add(1);
        session.status.state = CdpBrowserConnectionState::Connecting;
        session.status.error = None;
        self.sync_cdp_browser_desired();
        cx.notify();
    }

    pub(super) fn reconnect_cdp_browser(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        let Some(session) = self.cdp_browser_sessions.get_mut(&tab_id) else {
            return;
        };
        session.launch_url = session
            .status
            .page
            .as_ref()
            .map(|page| page.url.clone())
            .filter(|url| !url.starts_with("about:"));
        session.restart_nonce = session.restart_nonce.wrapping_add(1);
        session.status.state = CdpBrowserConnectionState::Connecting;
        session.status.error = None;
        self.sync_cdp_browser_desired();
        cx.notify();
    }

    pub(super) fn update_browser_tab_url(&mut self, tab_id: TabId, url: String) {
        let browser_id = self.workspace.layout.tab(tab_id).and_then(|tab| {
            let TabKind::Browser { browser_id, .. } = tab.kind else {
                return None;
            };
            browser_id
        });
        self.workspace.layout.set_tab_kind(
            tab_id,
            TabKind::Browser {
                browser_id: browser_id.or_else(|| Some(BrowserViewId::new())),
                url: Some(url),
            },
        );
    }

    pub(super) fn navigate_browser(&mut self, tab_id: TabId, raw: &str, cx: &mut Context<Self>) {
        let url = normalize_browser_url(raw);
        let Some(session) = self.browser_sessions.get_mut(&tab_id) else {
            return;
        };
        session.history.truncate(session.cursor + 1);
        if session.history.last().map(String::as_str) != Some(url.as_str()) {
            session.history.push(url.clone());
            session.cursor = session.history.len() - 1;
        }
        session.native_view.navigate(url.clone());
        session.last_error = None;
        let address_input = session.address_input.clone();
        let normalized_address = if url == "about:blank" {
            String::new()
        } else {
            url.clone()
        };
        cx.defer(move |cx| {
            address_input.update(cx, |input, cx| input.set_content(normalized_address, cx));
        });
        self.update_browser_tab_url(tab_id, url);
        self.persist_workspace_ui();
        cx.notify();
    }

    pub(super) fn step_browser_history(
        &mut self,
        tab_id: TabId,
        delta: isize,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.browser_sessions.get_mut(&tab_id) else {
            return;
        };
        let next = session.cursor.saturating_add_signed(delta);
        if next >= session.history.len() || next == session.cursor {
            return;
        }
        session.cursor = next;
        let url = session.current_url().to_string();
        session.native_view.navigate(url.clone());
        session.last_error = None;
        session.address_input.update(cx, |input, cx| {
            input.set_content(
                if url == "about:blank" {
                    String::new()
                } else {
                    url.clone()
                },
                cx,
            )
        });
        self.update_browser_tab_url(tab_id, url);
        self.persist_workspace_ui();
        cx.notify();
    }

    pub(super) fn reload_browser(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        let Some(session) = self.browser_sessions.get_mut(&tab_id) else {
            return;
        };
        session
            .native_view
            .command(ui_core::host::SurfaceCommand::Reload);
        session.last_error = None;
        cx.notify();
    }
}

impl ChroShell {
    pub(super) fn browser_toolbar_button(
        &self,
        tab_id: TabId,
        id: &'static str,
        icon_name: &'static str,
        action: BrowserToolbarAction,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(SharedString::from(format!("{id}-{tab_id}")))
            .size(px(26.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .text_color(if disabled { p::chevron() } else { p::muted() })
            .when(!disabled, |button| {
                button
                    .cursor_pointer()
                    .hover(|style| style.bg(p::hover()).text_color(p::text()))
                    .on_click(cx.listener(move |shell, _event, _window, cx| match action {
                        BrowserToolbarAction::Back => shell.step_browser_history(tab_id, -1, cx),
                        BrowserToolbarAction::Forward => shell.step_browser_history(tab_id, 1, cx),
                        BrowserToolbarAction::Reload => shell.reload_browser(tab_id, cx),
                    }))
            })
            .child(icon(
                icon_name,
                14.0,
                if disabled { p::chevron() } else { p::muted() },
            ))
            .into_any_element()
    }

    pub(super) fn browser_content(&self, tab_id: TabId, cx: &mut Context<Self>) -> AnyElement {
        let Some(session) = self.browser_sessions.get(&tab_id) else {
            return self.resource_empty_state(
                "Browser",
                "Starting browser…",
                "The native browser session is being prepared.",
            );
        };
        let address_input = session.address_input.clone();
        let native_view = session.native_view.clone();
        let current_url = session.current_url().to_string();
        let can_go_back = session.can_go_back();
        let can_go_forward = session.can_go_forward();
        let last_error = session
            .last_error
            .clone()
            .or_else(|| session.native_view.error());
        let runtime_url = native_view.current_url();
        let surface_url = current_url.clone();

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p::card_bg())
            .child(
                div()
                    .h(px(40.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(8.0))
                    .border_b_1()
                    .border_color(p::card_border())
                    .bg(p::hover())
                    .child(self.browser_toolbar_button(
                        tab_id,
                        "browser-back",
                        "arrow-left",
                        BrowserToolbarAction::Back,
                        !can_go_back,
                        cx,
                    ))
                    .child(self.browser_toolbar_button(
                        tab_id,
                        "browser-forward",
                        "chevron-right",
                        BrowserToolbarAction::Forward,
                        !can_go_forward,
                        cx,
                    ))
                    .child(self.browser_toolbar_button(
                        tab_id,
                        "browser-reload",
                        "refresh-cw",
                        BrowserToolbarAction::Reload,
                        false,
                        cx,
                    ))
                    .child(
                        input_chrome(&address_input, cx)
                            .ml(px(4.0))
                            .min_w_0()
                            .flex_1()
                            .h(px(24.0))
                            .flex()
                            .items_center()
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(p::card_border())
                            .bg(p::card_bg())
                            .px(px(7.0))
                            .child(address_input),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .bg(gpui::rgb(0xf7f7f8))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .child(native_view.clone().element(
                                ui_core::host::SurfaceSpec {
                                    kind: ui_core::host::SurfaceKind::Browser,
                                    resource: surface_url.clone(),
                                    init_script: None,
                                    scale: 1.0,
                                    rotation_degrees: 0,
                                },
                                self.host.clone(),
                                self.surface_mount.clone(),
                            )),
                    )
                    .when_some(last_error, |body, error| {
                        body.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(p::card_bg())
                                .text_size(px(12.0))
                                .text_color(p::error_text())
                                .child(format!("Couldn't load this page: {error}")),
                        )
                    }),
            )
            .child(
                div()
                    .h(px(24.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(10.0))
                    .border_t_1()
                    .border_color(p::card_border())
                    .text_size(px(9.5))
                    .text_color(p::muted())
                    .child(runtime_url.unwrap_or(current_url)),
            )
            .into_any_element()
    }

    pub(super) fn cdp_browser_toolbar_button(
        &self,
        tab_id: TabId,
        id: &'static str,
        icon_name: &'static str,
        command: Option<backend_protocol::BrowserInboundFrame>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let disabled = command.is_none();
        div()
            .id(SharedString::from(format!("{id}-{tab_id}")))
            .size(px(24.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .text_color(p::alpha(0xffffff, if disabled { 0.25 } else { 0.5 }))
            .when_some(command, |button, command| {
                button
                    .cursor_pointer()
                    .hover(|style| {
                        style
                            .bg(p::alpha(0xffffff, 0.05))
                            .text_color(p::alpha(0xffffff, 0.8))
                    })
                    .on_click(cx.listener(move |shell, _event, _window, _cx| {
                        shell.send_cdp_browser_command(tab_id, command.clone())
                    }))
            })
            .child(icon(
                icon_name,
                14.0,
                p::alpha(0xffffff, if disabled { 0.25 } else { 0.5 }),
            ))
            .into_any_element()
    }

    pub(super) fn cdp_browser_headless_button(
        &self,
        tab_id: TabId,
        id: &'static str,
        headless: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let color = if headless {
            p::alpha(0xffffff, 0.5)
        } else {
            gpui::rgb(0x38bdf8)
        };
        div()
            .id(SharedString::from(format!("{id}-{tab_id}")))
            .size(px(24.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .text_color(color)
            .cursor_pointer()
            .hover(|style| {
                style
                    .bg(p::alpha(0xffffff, 0.05))
                    .text_color(p::alpha(0xffffff, 0.8))
            })
            .on_click(cx.listener(move |shell, _event, _window, cx| {
                shell.toggle_cdp_browser_headless(tab_id, cx)
            }))
            .child(icon(
                if headless { "monitor" } else { "eye-off" },
                14.0,
                color,
            ))
            .into_any_element()
    }

    pub(super) fn cdp_browser_content(&self, tab_id: TabId, cx: &mut Context<Self>) -> AnyElement {
        let Some(session) = self.cdp_browser_sessions.get(&tab_id) else {
            return self.resource_empty_state(
                "CDP Browser",
                "Starting browser…",
                "The remote screencast session is being prepared.",
            );
        };
        let address_input = session.address_input.clone();
        let status = session.status.clone();
        let headless = session.headless;
        let frame = session.frame.clone();
        let focus = session.focus.clone();
        let bounds_store = session.bounds.clone();
        let viewport_store = session.last_viewport.clone();
        let shell = cx.entity();
        let current_target = status.page.as_ref().map(|page| page.target_id.clone());
        let reload =
            status
                .page
                .as_ref()
                .map(|page| backend_protocol::BrowserInboundFrame::Navigate {
                    url: page.url.clone(),
                });
        let show_overlay = matches!(
            status.state,
            CdpBrowserConnectionState::Closed | CdpBrowserConnectionState::Error
        );
        let tabs = (status.tabs.len() > 1).then(|| {
            status
                .tabs
                .iter()
                .enumerate()
                .map(|(index, tab)| {
                    let active = current_target.as_deref() == Some(tab.target_id.as_str());
                    let switch_target = tab.target_id.clone();
                    let close_target = tab.target_id.clone();
                    let label = if !tab.title.trim().is_empty() {
                        tab.title.clone()
                    } else if !tab.url.trim().is_empty() {
                        tab.url.clone()
                    } else {
                        "Untitled".into()
                    };
                    let group = SharedString::from(format!("cdp-tab-group-{tab_id}-{index}"));
                    div()
                        .id(("cdp-browser-tab", index))
                        .group(group.clone())
                        .max_w(px(180.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(p::alpha(0xffffff, if active { 0.15 } else { 0.05 }))
                        .text_color(p::alpha(0xffffff, if active { 0.9 } else { 0.55 }))
                        .when(!active, |row| {
                            row.hover(|style| style.bg(p::alpha(0xffffff, 0.1)))
                        })
                        .child(
                            div()
                                .id(("cdp-browser-switch-tab", index))
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .cursor_pointer()
                                .on_click(cx.listener(move |shell, _event, _window, _cx| {
                                    shell.send_cdp_browser_command(
                                        tab_id,
                                        backend_protocol::BrowserInboundFrame::SwitchTab {
                                            target_id: switch_target.clone(),
                                        },
                                    )
                                }))
                                .child(label),
                        )
                        .child(
                            div()
                                .id(("cdp-browser-close-tab", index))
                                .size(px(14.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .opacity(0.0)
                                .group_hover(group, |style| style.opacity(1.0))
                                .cursor_pointer()
                                .on_click(cx.listener(move |shell, _event, _window, cx| {
                                    cx.stop_propagation();
                                    shell.send_cdp_browser_command(
                                        tab_id,
                                        backend_protocol::BrowserInboundFrame::CloseTab {
                                            target_id: close_target.clone(),
                                        },
                                    )
                                }))
                                .child(icon("x", 12.0, p::alpha(0xffffff, 0.55))),
                        )
                        .into_any_element()
                })
                .collect::<Vec<_>>()
        });

        let paint_bounds = bounds_store.clone();
        let paint_viewport = viewport_store.clone();
        let resize_shell = shell.clone();
        let surface = div()
            .id(SharedString::from(format!("cdp-browser-surface-{tab_id}")))
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .bg(gpui::rgb(0x0a0a0a))
            .track_focus(&focus)
            .on_key_down(cx.listener(move |shell, event, window, cx| {
                shell.handle_cdp_browser_key_down(tab_id, event, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |shell, event, window, cx| {
                    shell.handle_cdp_browser_mouse_down(tab_id, event, window, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |shell, event, window, cx| {
                    shell.handle_cdp_browser_mouse_down(tab_id, event, window, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |shell, event, window, cx| {
                    shell.handle_cdp_browser_mouse_down(tab_id, event, window, cx)
                }),
            )
            .on_scroll(cx.listener(move |shell, event, window, cx| {
                shell.handle_cdp_browser_scroll(tab_id, event, window, cx)
            }))
            .when_some(frame, |surface, frame| {
                surface.child(
                    crate::user_images::user_img(frame)
                        .live()
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Contain)
                        .id("browser-stream-frame"),
                )
            })
            .child(
                canvas(
                    |_bounds, _window, _cx| {},
                    move |bounds, _measurement, window, cx| {
                        *paint_bounds.borrow_mut() = Some(bounds);
                        let scale = window.scale_factor();
                        let viewport = (
                            (f32::from(bounds.size.width) * scale).floor().max(1.0) as u32,
                            (f32::from(bounds.size.height) * scale).floor().max(1.0) as u32,
                        );
                        if *paint_viewport.borrow() != Some(viewport) {
                            *paint_viewport.borrow_mut() = Some(viewport);
                            resize_shell.update(cx, |shell, _cx| {
                                shell.send_cdp_browser_command(
                                    tab_id,
                                    backend_protocol::BrowserInboundFrame::Resize {
                                        width: viewport.0,
                                        height: viewport.1,
                                    },
                                );
                            });
                        }
                    },
                )
                .absolute()
                .inset_0(),
            );

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(gpui::rgb(0x0a0a0a))
            .text_size(px(12.0))
            .text_color(p::alpha(0xffffff, 0.85))
            .child(
                div()
                    .h(px(36.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(8.0))
                    .border_b_1()
                    .border_color(p::alpha(0xffffff, 0.1))
                    .bg(p::alpha(0x000000, 0.4))
                    .child(self.cdp_browser_toolbar_button(
                        tab_id,
                        "cdp-browser-back",
                        "arrow-left",
                        Some(backend_protocol::BrowserInboundFrame::Back),
                        cx,
                    ))
                    .child(self.cdp_browser_toolbar_button(
                        tab_id,
                        "cdp-browser-forward",
                        "chevron-right",
                        Some(backend_protocol::BrowserInboundFrame::Forward),
                        cx,
                    ))
                    .child(self.cdp_browser_toolbar_button(
                        tab_id,
                        "cdp-browser-reload",
                        "refresh-cw",
                        reload,
                        cx,
                    ))
                    .child(
                        input_chrome(&address_input, cx)
                            .min_w_0()
                            .flex_1()
                            .h(px(24.0))
                            .flex()
                            .items_center()
                            .rounded(px(4.0))
                            .bg(p::card_bg())
                            .px(px(8.0))
                            .text_color(p::text())
                            .child(address_input),
                    )
                    // The pinned BrowserPane intentionally exposes the launch
                    // mode toggle on both sides of the new-tab button.
                    .child(self.cdp_browser_headless_button(
                        tab_id,
                        "cdp-browser-launch-mode-ja",
                        headless,
                        cx,
                    ))
                    .child(self.cdp_browser_toolbar_button(
                        tab_id,
                        "cdp-browser-new-tab",
                        "plus",
                        Some(backend_protocol::BrowserInboundFrame::NewTab {
                            url: Some("about:blank".into()),
                        }),
                        cx,
                    ))
                    .child(self.cdp_browser_headless_button(
                        tab_id,
                        "cdp-browser-launch-mode-en",
                        headless,
                        cx,
                    )),
            )
            .when_some(tabs, |pane, tabs| {
                pane.child(
                    div()
                        .id(SharedString::from(format!("cdp-browser-tabs-{tab_id}")))
                        .h(px(28.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .horizontal_scroll()
                        .px(px(8.0))
                        .py(px(4.0))
                        .border_b_1()
                        .border_color(p::alpha(0xffffff, 0.1))
                        .bg(p::alpha(0x000000, 0.2))
                        .children(tabs),
                )
            })
            .child(surface)
            .when(show_overlay, |pane| {
                pane.child(
                    div()
                        .absolute()
                        .top(px(48.0))
                        .right(px(12.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(p::alpha(0xffffff, 0.1))
                        .bg(p::alpha(0x000000, 0.8))
                        .text_size(px(10.0))
                        .text_color(p::alpha(0xffffff, 0.7))
                        .child(
                            status
                                .error
                                .unwrap_or_else(|| self.text(T::McpStatusDisconnected).into()),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "cdp-browser-reconnect-{tab_id}"
                                )))
                                .px(px(8.0))
                                .py(px(2.0))
                                .rounded(px(3.0))
                                .border_1()
                                .border_color(p::alpha(0xffffff, 0.1))
                                .text_color(p::alpha(0xffffff, 0.8))
                                .cursor_pointer()
                                .hover(|style| style.bg(p::alpha(0xffffff, 0.05)))
                                .on_click(cx.listener(move |shell, _event, _window, cx| {
                                    shell.reconnect_cdp_browser(tab_id, cx)
                                }))
                                .child(self.text(T::BrowserReconnect)),
                        ),
                )
            })
            .into_any_element()
    }
}
