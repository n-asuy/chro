//! Browser tabs: a native web view per tab, its address bar and toolbar.

use super::*;

/// The address a typed entry opens: a URL as written, a bare host over
/// https, and anything else as a web search.
pub(in crate::shell) fn normalize_browser_url(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return "about:blank".into();
    }
    let explicit_scheme = trimmed.split_once("://").is_some_and(|(scheme, _)| {
        let mut chars = scheme.chars();
        chars
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
            && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '.' | '-'))
    });
    if explicit_scheme || trimmed.starts_with("about:") {
        return trimmed.into();
    }
    if !trimmed.chars().any(char::is_whitespace) && trimmed.contains('.') {
        return format!("https://{trimmed}");
    }
    let mut query = String::with_capacity(trimmed.len());
    for byte in trimmed.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            query.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(query, "%{byte:02X}");
        }
    }
    format!("https://www.google.com/search?q={query}")
}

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
            let shell = cx.weak_entity();
            address_input.update(cx, |input, cx| {
                input.set_content(address_text(&initial_url), cx);
                input.set_on_submit(move |address, _window, cx| {
                    let address = address.to_string();
                    let _ =
                        shell.update(cx, |shell, cx| shell.navigate_browser(tab_id, &address, cx));
                });
            });
            let native_view = crate::surface_slot::SurfaceSlot::new();
            let shell = cx.weak_entity();
            native_view.set_listener(move |event, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.apply_browser_surface_event(tab_id, event, cx)
                });
            });
            self.browser_sessions.insert(
                tab_id,
                BrowserPaneSession {
                    address_input,
                    native_view,
                    surface_url: initial_url,
                    error: None,
                    page_scale: 1.0,
                },
            );
        }
    }

    /// Follows what the tab's web view reports: the address it shows, from
    /// the user's navigation, a link, a redirect or its own history, and a
    /// page that failed to load.
    fn apply_browser_surface_event(
        &mut self,
        tab_id: TabId,
        event: &ui_core::host::SurfaceEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.browser_sessions.get_mut(&tab_id) else {
            return;
        };
        match event {
            ui_core::host::SurfaceEvent::Url(url) => {
                // WKWebView reports an empty URL or `about:blank` before a
                // navigation commits or when it silently refuses a load.
                // Never let that erase the requested address or saved tab URL.
                if url.is_empty() || (url == "about:blank" && session.surface_url != "about:blank")
                {
                    return;
                }
                session.error = None;
                let text = address_text(url);
                session
                    .address_input
                    .update(cx, |input, cx| input.set_content(text, cx));
                if self.update_browser_tab_url(tab_id, url.clone()) {
                    self.persist_workspace_ui();
                }
                cx.notify();
            }
            ui_core::host::SurfaceEvent::Error(error) => {
                session.error = Some(error.clone());
                cx.notify();
            }
            ui_core::host::SurfaceEvent::Focused => self.focus_surface_tabs(vec![tab_id], cx),
            _ => {}
        }
    }

    /// Records `url` as the tab's address; whether it changed.
    fn update_browser_tab_url(&mut self, tab_id: TabId, url: String) -> bool {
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
        )
    }

    pub(super) fn navigate_browser(&mut self, tab_id: TabId, raw: &str, cx: &mut Context<Self>) {
        let url = normalize_browser_url(raw);
        let Some(session) = self.browser_sessions.get_mut(&tab_id) else {
            return;
        };
        if ui_core::external_url::blocked_browser_port(&url).is_some() {
            session.native_view.hide();
        } else {
            session.native_view.navigate(url.clone());
        }
        session.surface_url = url.clone();
        session.error = None;
        let address_input = session.address_input.clone();
        let text = address_text(&url);
        // The address bar submits from inside its own update.
        cx.defer(move |cx| address_input.update(cx, |input, cx| input.set_content(text, cx)));
        if self.update_browser_tab_url(tab_id, url) {
            self.persist_workspace_ui();
        }
        cx.notify();
    }

    /// Back, Forward and Reload act on the web view's own history; the
    /// address it then shows arrives as a reported URL.
    pub(super) fn apply_browser_toolbar_action(
        &mut self,
        tab_id: TabId,
        action: BrowserToolbarAction,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.browser_sessions.get_mut(&tab_id) else {
            return;
        };
        session.native_view.command(match action {
            BrowserToolbarAction::Back => ui_core::host::SurfaceCommand::Back,
            BrowserToolbarAction::Forward => ui_core::host::SurfaceCommand::Forward,
            BrowserToolbarAction::Reload => ui_core::host::SurfaceCommand::Reload,
        });
        session.error = None;
        cx.notify();
    }
}

/// What the address bar shows for `url`: nothing for a blank page.
fn address_text(url: &str) -> String {
    if url == "about:blank" {
        String::new()
    } else {
        url.to_owned()
    }
}

impl ChroShell {
    pub(super) fn browser_toolbar_button(
        &self,
        tab_id: TabId,
        id: &'static str,
        icon_name: &'static str,
        action: BrowserToolbarAction,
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
            .text_color(p::muted())
            .cursor_pointer()
            .hover(|style| style.bg(p::hover()).text_color(p::text()))
            .on_click(cx.listener(move |shell, _event, _window, cx| {
                shell.apply_browser_toolbar_action(tab_id, action, cx)
            }))
            .child(icon(icon_name, 14.0, p::muted()))
            .into_any_element()
    }

    pub(super) fn browser_content(&self, tab_id: TabId, cx: &mut Context<Self>) -> AnyElement {
        let Some(session) = self.browser_sessions.get(&tab_id) else {
            return self.resource_empty_state(
                self.text(T::CaptureBrowser),
                "Starting browser…",
                "The native browser session is being prepared.",
            );
        };
        let address_input = session.address_input.clone();
        let native_view = session.native_view.clone();
        let surface_url = session.surface_url.clone();
        let blocked_port = ui_core::external_url::blocked_browser_port(&surface_url);
        let error = session.error.clone();
        let page_scale = session.page_scale;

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
                        cx,
                    ))
                    .child(self.browser_toolbar_button(
                        tab_id,
                        "browser-forward",
                        "chevron-right",
                        BrowserToolbarAction::Forward,
                        cx,
                    ))
                    .child(self.browser_toolbar_button(
                        tab_id,
                        "browser-reload",
                        "refresh-cw",
                        BrowserToolbarAction::Reload,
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
                    )
                    // Like a browser's zoom indicator: shown only off 100%,
                    // and a click returns the page to its own size.
                    .when(page_scale != 1.0, |bar| {
                        bar.child(
                            div()
                                .id(SharedString::from(format!("browser-zoom-{tab_id}")))
                                .h(px(24.0))
                                .px(px(7.0))
                                .flex()
                                .items_center()
                                .rounded(px(4.0))
                                .text_size(px(11.0))
                                .text_color(p::muted())
                                .cursor_pointer()
                                .hover(|style| style.bg(p::card_bg()).text_color(p::text()))
                                .on_click(cx.listener(move |shell, _event, _window, cx| {
                                    if let Some(session) = shell.browser_sessions.get_mut(&tab_id) {
                                        session.page_scale = 1.0;
                                        cx.notify();
                                    }
                                }))
                                .child(crate::pane_zoom::percent_label(page_scale)),
                        )
                    }),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .bg(gpui::rgb(0xf7f7f8))
                    .when_some(blocked_port, |body, port| {
                        let open_url = surface_url.clone();
                        let message = self
                            .text(T::BrowserBlockedPort)
                            .replace("{port}", &port.to_string());
                        let hint = self.text(T::BrowserBlockedPortHint);
                        let button_label = self.text(T::BrowserOpenInSystem);
                        body.child(
                            div()
                                .id(SharedString::from(format!("browser-blocked-port-{tab_id}")))
                                .absolute()
                                .inset_0()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .gap(px(10.0))
                                .px(px(24.0))
                                .bg(p::card_bg())
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(p::text())
                                        .child(message),
                                )
                                .child(
                                    div()
                                        .max_w(px(420.0))
                                        .text_center()
                                        .text_size(px(12.0))
                                        .text_color(p::muted())
                                        .child(hint),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "browser-open-external-{tab_id}"
                                        )))
                                        .mt(px(4.0))
                                        .h(px(30.0))
                                        .px(px(12.0))
                                        .flex()
                                        .items_center()
                                        .rounded(px(6.0))
                                        .border_1()
                                        .border_color(p::card_border())
                                        .bg(p::hover())
                                        .text_size(px(12.0))
                                        .text_color(p::text())
                                        .cursor_pointer()
                                        .hover(|style| style.bg(p::card_bg()))
                                        .on_click(cx.listener(move |shell, _event, _window, cx| {
                                            shell.open_external_url(&open_url, cx);
                                        }))
                                        .child(button_label),
                                ),
                        )
                    })
                    .when(blocked_port.is_none(), |body| {
                        body.child(
                            div()
                                .absolute()
                                .inset_0()
                                .child(native_view.clone().element(
                                    ui_core::host::SurfaceSpec {
                                        kind: ui_core::host::SurfaceKind::Browser,
                                        resource: surface_url.clone(),
                                        init_script: None,
                                        scale: page_scale,
                                        rotation_degrees: 0,
                                    },
                                    self.host.clone(),
                                    self.surface_mount.clone(),
                                )),
                        )
                        .when_some(error, |body, error| {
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
                        })
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use ui_core::host::{Handle, SurfaceCommand, SurfaceEvent, SurfaceKind};

    use super::*;
    use crate::shell::test_host::{open_fixture_project, open_window_with_surfaces, TestHost};

    fn draw(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    /// Opens a browser tab and shows it, so the host created its surface.
    /// Returns the tab and the index and handle of its surface.
    fn open_browser(
        shell: &Entity<ChroShell>,
        host: &TestHost,
        cx: &mut gpui::VisualTestContext,
    ) -> (TabId, usize, Handle) {
        open_fixture_project(shell, cx);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_browser_tab("about:blank".into(), cx)
            })
        });
        cx.run_until_parked();
        draw(cx);
        let tab_id = cx.update(|_, cx| {
            shell
                .read(cx)
                .active_surface_tab()
                .map(|tab| tab.id)
                .expect("the browser tab is active")
        });
        let index = host
            .created_surfaces()
            .iter()
            .position(|spec| spec.kind == SurfaceKind::Browser)
            .expect("the browser tab shows a browser surface");
        (tab_id, index, Handle(index as u64 + 1))
    }

    #[gpui::test]
    fn back_and_forward_go_to_the_browser_surface(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx, host) = open_window_with_surfaces(clock, cx);
        let cx = &mut window_cx;
        let (tab_id, _, handle) = open_browser(&shell, &host, cx);

        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.apply_browser_toolbar_action(tab_id, BrowserToolbarAction::Back, cx);
                shell.apply_browser_toolbar_action(tab_id, BrowserToolbarAction::Forward, cx);
            })
        });
        cx.run_until_parked();

        let history = host
            .surface_commands()
            .into_iter()
            .filter(|(id, command)| {
                *id == handle && matches!(command, SurfaceCommand::Back | SurfaceCommand::Forward)
            })
            .map(|(_, command)| command)
            .collect::<Vec<_>>();
        assert_eq!(history, [SurfaceCommand::Back, SurfaceCommand::Forward]);
    }

    #[gpui::test]
    fn the_address_bar_shows_the_address_the_surface_reports(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx, host) = open_window_with_surfaces(clock, cx);
        let cx = &mut window_cx;
        let (tab_id, index, _) = open_browser(&shell, &host, cx);

        host.report(
            index,
            SurfaceEvent::Url("https://example.test/after".into()),
        );
        cx.run_until_parked();

        cx.update(|_, cx| {
            let shell = shell.read(cx);
            let session = &shell.browser_sessions[&tab_id];
            assert_eq!(
                session.address_input.read(cx).content(),
                "https://example.test/after"
            );
            let Some(TabKind::Browser { url, .. }) =
                shell.workspace.layout.tab(tab_id).map(|tab| &tab.kind)
            else {
                panic!("the tab is still a browser tab");
            };
            assert_eq!(url.as_deref(), Some("https://example.test/after"));
        });
    }

    /// Clicks the conversation link `url` with `opener`, from the tab that
    /// is active at the time, and draws the result.
    fn click_conversation_link(
        shell: &Entity<ChroShell>,
        url: &str,
        opener: crate::external_navigation::LinkOpener,
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let tab_id = shell.active_surface_tab().map(|tab| tab.id);
                shell.activate_conversation_link(
                    tab_id.unwrap_or_default(),
                    ConversationLinkAction::External(url.into()),
                    None,
                    opener,
                    cx,
                );
            })
        });
        cx.run_until_parked();
        draw(cx);
    }

    fn browser_tab_urls(
        shell: &Entity<ChroShell>,
        cx: &mut gpui::VisualTestContext,
    ) -> Vec<String> {
        cx.update(|_, cx| {
            shell
                .read(cx)
                .workspace
                .layout
                .tabs()
                .into_iter()
                .filter_map(|tab| match &tab.kind {
                    TabKind::Browser { url, .. } => url.clone(),
                    _ => None,
                })
                .collect()
        })
    }

    #[gpui::test]
    fn a_clicked_web_link_opens_in_a_browser_tab(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx, host) = open_window_with_surfaces(clock, cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);

        click_conversation_link(
            &shell,
            "http://127.0.0.1:14876/",
            crate::external_navigation::LinkOpener::InApp,
            cx,
        );

        assert_eq!(browser_tab_urls(&shell, cx), ["http://127.0.0.1:14876/"]);
        let browser_surfaces = host
            .created_surfaces()
            .into_iter()
            .filter(|spec| spec.kind == SurfaceKind::Browser)
            .map(|spec| spec.resource)
            .collect::<Vec<_>>();
        assert_eq!(browser_surfaces, ["http://127.0.0.1:14876/"]);
        assert_eq!(cx.opened_url(), None, "the system browser stays closed");
    }

    #[gpui::test]
    fn a_blocked_port_link_keeps_its_url_without_mounting_about_blank(
        cx: &mut gpui::TestAppContext,
    ) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx, host) = open_window_with_surfaces(clock, cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);

        let url = "http://127.0.0.1:4190/#diff/0a962246-8b21-4f5d-a5b9-dc1aa0575608";
        click_conversation_link(
            &shell,
            url,
            crate::external_navigation::LinkOpener::InApp,
            cx,
        );

        assert_eq!(browser_tab_urls(&shell, cx), [url]);
        let tab_id = cx.update(|_, cx| shell.read(cx).active_surface_tab().unwrap().id);
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            let session = &shell.browser_sessions[&tab_id];
            assert_eq!(session.address_input.read(cx).content(), url);
        });
        assert!(
            host.created_surfaces()
                .iter()
                .all(|spec| spec.kind != SurfaceKind::Browser),
            "blocked ports must not mount a silent about:blank webview"
        );
    }

    #[gpui::test]
    fn blank_url_events_do_not_erase_a_loaded_or_requested_address(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx, host) = open_window_with_surfaces(clock, cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);

        let url = "http://127.0.0.1:4186/#diff/1234";
        click_conversation_link(
            &shell,
            url,
            crate::external_navigation::LinkOpener::InApp,
            cx,
        );
        let index = host
            .created_surfaces()
            .iter()
            .position(|spec| spec.kind == SurfaceKind::Browser)
            .expect("browser surface created");
        host.report(index, SurfaceEvent::Url("about:blank".into()));
        host.report(index, SurfaceEvent::Url(String::new()));
        cx.run_until_parked();
        draw(cx);

        assert_eq!(browser_tab_urls(&shell, cx), [url]);
        let tab_id = cx.update(|_, cx| shell.read(cx).active_surface_tab().unwrap().id);
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            let session = &shell.browser_sessions[&tab_id];
            assert_eq!(session.address_input.read(cx).content(), url);
        });
    }

    #[gpui::test]
    fn a_secondary_click_opens_a_web_link_in_the_system_browser(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx, _host) = open_window_with_surfaces(clock, cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);

        click_conversation_link(
            &shell,
            "https://example.test/page",
            crate::external_navigation::LinkOpener::System,
            cx,
        );

        assert!(browser_tab_urls(&shell, cx).is_empty());
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://example.test/page")
        );
    }

    #[gpui::test]
    fn mail_and_phone_links_go_to_the_system(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx, _host) = open_window_with_surfaces(clock, cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);

        for url in ["mailto:support@example.test", "tel:+81-3-1234-5678"] {
            click_conversation_link(
                &shell,
                url,
                crate::external_navigation::LinkOpener::InApp,
                cx,
            );
            assert_eq!(cx.opened_url().as_deref(), Some(url));
        }
        assert!(browser_tab_urls(&shell, cx).is_empty());
    }
}
