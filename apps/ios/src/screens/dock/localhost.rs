//! The dock's Localhost preview: the development servers the desktop found
//! in its projects' worktrees. Choosing one, or typing a port, opens the
//! remote browser on it. Nothing here opens Safari: `localhost` on the phone
//! is the phone itself.
use super::{sheet_hint, Panels};
use crate::services::localhost::{self, DetectedPort, Overview, PreviewSession};
use crate::shell::PanelRoute;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::search_field::bare_input;
use crate::ui::text_input::TextInput;
use crate::ui::{self, icon, icon_button};
use gpui::{div, prelude::*, px, AnyElement, Context, Entity, IntoElement, SharedString, Window};
use std::rc::Rc;

const UPDATE: &str = "Update Chro on your Mac to browse its development servers from here.";
const UNREACHABLE: &str = "Cannot reach your Mac. Check the connection and try again.";
const EMPTY: &str = concat!(
    "No development servers are running in your projects. ",
    "Start one on your Mac and tap Refresh, or enter its port below."
);

enum State {
    Scanning,
    Unreachable,
    Scanned(Overview),
}

pub(super) struct Servers {
    panels: Rc<Panels>,
    state: State,
    port: Entity<TextInput>,
}

impl Servers {
    pub(super) fn new(panels: Rc<Panels>, cx: &mut Context<Self>) -> Self {
        let port = bare_input("Port, for example 3000", cx);
        let weak = cx.weak_entity();
        port.update(cx, |input, _| {
            input.set_on_submit(move |_, window, cx| {
                weak.update(cx, |this, cx| this.open_typed(window, cx)).ok();
            });
        });
        let mut servers = Self {
            panels,
            state: State::Scanning,
            port,
        };
        servers.scan(cx);
        servers
    }

    fn scan(&mut self, cx: &mut Context<Self>) {
        // A rescan keeps the list on screen until the answer replaces it.
        if !matches!(self.state, State::Scanned(_)) {
            self.state = State::Scanning;
        }
        let request = localhost::overview(self.panels.calls.client());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.state = result.map_or(State::Unreachable, State::Scanned);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn open(&self, port: u16, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.panels
            .open(PanelRoute::LocalhostBrowser { port, path }, window, cx);
    }

    fn open_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let port = parse_port(self.port.read(cx).content());
        self.port
            .update(cx, |input, cx| input.set_invalid(port.is_none(), cx));
        if let Some(port) = port {
            let path = self.resume_path(port);
            self.open(port, path, window, cx);
        }
    }

    /// The page already open on `port`, so opening it again keeps the place.
    fn session_on(&self, port: u16) -> Option<&PreviewSession> {
        match &self.state {
            State::Scanned(overview) => overview.session.as_ref().filter(|s| s.port == port),
            _ => None,
        }
    }

    fn resume_path(&self, port: u16) -> String {
        self.session_on(port)
            .map_or_else(|| "/".into(), PreviewSession::address)
    }

    fn port_row(&self, port: &DetectedPort, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.palette().clone();
        let number = port.port;
        let title = port
            .project_name
            .clone()
            .or_else(|| port.process_name.clone())
            .unwrap_or_else(|| "localhost".into());
        let mut details: Vec<String> = Vec::new();
        if let Some(branch) = &port.worktree_branch {
            details.push(branch.clone());
        }
        if let (Some(process), Some(_)) = (&port.process_name, &port.project_name) {
            details.push(process.clone());
        }
        let open = self.session_on(number).map(PreviewSession::address);
        if let Some(path) = &open {
            details.push(format!("Open at {path}"));
        }
        let selector: SharedString = format!("localhost-port-{number}").into();
        div()
            .id(("localhost-port", usize::from(number)))
            .debug_selector(move || selector.to_string())
            .min_h(px(60.))
            .px(px(14.))
            .py(px(10.))
            .gap(px(12.))
            .flex()
            .items_center()
            .active(|s| s.bg(p.pressed))
            .child(
                div()
                    .flex_none()
                    .min_w(px(62.))
                    .text_style(TextStyle::new(15.).mono().weight(600.))
                    .text_color(p.primary)
                    .child(format!(":{number}")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_style(ui::text::ROW_TITLE)
                            .text_color(p.fg)
                            .child(title),
                    )
                    .when(!details.is_empty(), |column| {
                        column.child(
                            div()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_style(ui::text::ROW_SUBLINE)
                                .text_color(p.t300)
                                .child(details.join(" · ")),
                        )
                    }),
            )
            .child(icon("chevron-right", 18., p.t400))
            .on_click(cx.listener(move |this, _, window, cx| {
                let path = this.resume_path(number);
                this.open(number, path, window, cx);
            }))
            .into_any_element()
    }

    fn port_list(&self, ports: &[DetectedPort], cx: &mut Context<Self>) -> AnyElement {
        let p = cx.palette().clone();
        let mut list = div()
            .mx(px(12.))
            .flex()
            .flex_col()
            .rounded(px(12.))
            .border_1()
            .border_color(p.border)
            .overflow_hidden();
        for (index, port) in ports.iter().enumerate() {
            if index > 0 {
                list = list.child(div().ml(px(88.)).h(px(1.)).bg(p.border));
            }
            list = list.child(self.port_row(port, cx));
        }
        list.into_any_element()
    }

    fn manual_entry(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let focus = self.port.read(cx).focus_handle();
        let focused = focus.is_focused(window);
        div()
            .px(px(12.))
            .pt(px(16.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(44.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(if focused { p.primary } else { p.border })
                    .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                        window.focus(&focus, cx);
                        window.request_virtual_keyboard();
                    })
                    .child(
                        div()
                            .text_style(TextStyle::new(15.).mono())
                            .text_color(p.t300)
                            .child(":"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_style(TextStyle::new(15.))
                            .child(self.port.clone()),
                    ),
            )
            .child(
                div()
                    .id("localhost-open-port")
                    .debug_selector(|| "localhost-open-port".into())
                    .flex_none()
                    .h(px(44.))
                    .px(px(16.))
                    .flex()
                    .items_center()
                    .rounded(px(10.))
                    .bg(p.primary)
                    .text_style(TextStyle::new(15.).weight(600.))
                    .text_color(p.primary_foreground)
                    .active(|s| s.opacity(0.85))
                    .child("Open")
                    .on_click(cx.listener(|this, _, window, cx| this.open_typed(window, cx))),
            )
    }
}

/// A port typed as `3000` or `:3000`.
fn parse_port(text: &str) -> Option<u16> {
    text.trim()
        .trim_start_matches(':')
        .parse::<u16>()
        .ok()
        .filter(|port| *port > 0)
}

impl Render for Servers {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let header = div()
            .flex()
            .items_center()
            .pl(px(16.))
            .pr(px(4.))
            .min_h(px(44.))
            .child(
                div()
                    .flex_1()
                    .text_style(ui::text::SHEET_TITLE)
                    .text_color(p.fg)
                    .child("Localhost preview"),
            )
            .child(icon_button(
                "localhost-refresh",
                "refresh-cw",
                cx,
                cx.listener(|this, _, _, cx| this.scan(cx)),
            ));
        let (body, offer_entry): (AnyElement, bool) = match &self.state {
            State::Scanning => (
                sheet_hint("Looking for development servers…", cx).into_any_element(),
                false,
            ),
            State::Unreachable => (
                div()
                    .debug_selector(|| "localhost-unreachable".into())
                    .child(sheet_hint(UNREACHABLE, cx))
                    .into_any_element(),
                false,
            ),
            State::Scanned(overview) if !overview.screencast => (
                div()
                    .debug_selector(|| "localhost-update".into())
                    .child(sheet_hint(UPDATE, cx))
                    .into_any_element(),
                false,
            ),
            State::Scanned(overview) => {
                let ports = overview.listed_ports();
                if ports.is_empty() {
                    (
                        div()
                            .debug_selector(|| "localhost-empty".into())
                            .child(sheet_hint(EMPTY, cx))
                            .into_any_element(),
                        true,
                    )
                } else {
                    (self.port_list(&ports, cx), true)
                }
            }
        };
        div().size_full().flex().flex_col().child(header).child(
            div()
                .id("localhost-servers")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .pb(px(16.))
                .child(body)
                .when(offer_entry, |column| {
                    column
                        .child(self.manual_entry(window, cx))
                        .child(sheet_hint(
                            "The page runs on your Mac. You see and control it here.",
                            cx,
                        ))
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::remote_browser::harness::{wait_for, window, Desk};
    use super::*;
    use crate::shell::Route;
    use serde_json::json;

    fn overview() -> serde_json::Value {
        json!({
            "port": 5173,
            "screencast": true,
            "ports": [
                {"port": 5173, "process_name": "node", "project_name": "web-app",
                 "worktree_branch": "feat/auth", "url": "http://localhost:5173/"},
                {"port": 3000, "process_name": "vite"}
            ],
            "session": {"port": 5173, "url": "http://localhost:5173/dashboard", "seq": 3}
        })
    }

    fn servers<'a>(
        cx: &'a mut gpui::TestAppContext,
        desk: &Desk,
    ) -> (
        Entity<Servers>,
        Entity<crate::shell::Navigator>,
        &'a mut gpui::VisualTestContext,
    ) {
        let slot = Rc::new(std::cell::RefCell::new(None));
        let held = slot.clone();
        let (_, nav, cx) = window(cx, desk, move |panels, cx| {
            let servers = cx.new(|cx| Servers::new(panels, cx));
            *held.borrow_mut() = Some(servers.clone());
            servers.into()
        });
        let servers = slot.borrow_mut().take().expect("the root was built");
        (servers, nav, cx)
    }

    fn opened(desk: &Desk) -> Vec<serde_json::Value> {
        desk.posts()
            .into_iter()
            .filter(|body| body["action"] == "open")
            .collect()
    }

    #[test]
    fn typed_ports_accept_a_leading_colon_and_reject_the_rest() {
        assert_eq!(parse_port(" 3000 "), Some(3000));
        assert_eq!(parse_port(":5173"), Some(5173));
        for text in ["", "0", "abc", "70000", "30 00"] {
            assert_eq!(parse_port(text), None, "{text}");
        }
    }

    #[gpui::test]
    fn detected_ports_are_listed_and_a_tap_opens_the_browser_where_the_page_is(
        cx: &mut gpui::TestAppContext,
    ) {
        let desk = Desk::new(overview());
        let (_, nav, cx) = servers(cx, &desk);
        wait_for(cx, "the detected ports", |cx| {
            cx.debug_bounds("localhost-port-5173").is_some()
        });
        assert!(cx.debug_bounds("localhost-port-3000").is_some());
        let row = cx.debug_bounds("localhost-port-5173").unwrap();
        cx.simulate_click(row.center(), gpui::Modifiers::none());
        wait_for(cx, "the open action", |_| !opened(&desk).is_empty());
        let open = &opened(&desk)[0];
        assert_eq!(open["port"], 5173);
        assert_eq!(open["path"], "/dashboard");
        assert_eq!(open["view_mode"], "mobile");
        assert!(open["viewport_width"].as_u64().unwrap() >= 320);
        nav.read_with(cx, |nav, _| {
            assert_eq!(
                nav.top(),
                Some(&Route::Panel(PanelRoute::LocalhostBrowser {
                    port: 5173,
                    path: "/dashboard".into()
                }))
            );
        });
    }

    #[gpui::test]
    fn a_typed_port_opens_at_the_root_and_a_bad_one_is_marked(cx: &mut gpui::TestAppContext) {
        let desk = Desk::new(overview());
        let (servers, nav, cx) = servers(cx, &desk);
        wait_for(cx, "the detected ports", |cx| {
            cx.debug_bounds("localhost-port-3000").is_some()
        });
        servers.update_in(cx, |servers, window, cx| {
            servers
                .port
                .update(cx, |input, cx| input.set_content("abc", cx));
            servers.open_typed(window, cx);
        });
        nav.read_with(cx, |nav, _| assert_eq!(nav.top(), None));
        servers.update_in(cx, |servers, window, cx| {
            servers
                .port
                .update(cx, |input, cx| input.set_content(":3000", cx));
            servers.open_typed(window, cx);
        });
        wait_for(cx, "the open action", |_| !opened(&desk).is_empty());
        assert_eq!(opened(&desk)[0]["port"], 3000);
        assert_eq!(opened(&desk)[0]["path"], "/");
    }

    #[gpui::test]
    fn no_ports_say_how_to_start_one_and_offer_a_typed_port(cx: &mut gpui::TestAppContext) {
        let desk = Desk::new(json!({"screencast": true, "ports": []}));
        let (_, _, cx) = servers(cx, &desk);
        wait_for(cx, "the empty list", |cx| {
            cx.debug_bounds("localhost-empty").is_some()
        });
        assert!(cx.debug_bounds("localhost-open-port").is_some());
    }

    #[gpui::test]
    fn an_older_desktop_asks_for_an_update_instead_of_listing(cx: &mut gpui::TestAppContext) {
        let desk = Desk::new(json!({"port": 5173}));
        let (_, _, cx) = servers(cx, &desk);
        wait_for(cx, "the update hint", |cx| {
            cx.debug_bounds("localhost-update").is_some()
        });
        assert!(cx.debug_bounds("localhost-port-5173").is_none());
    }
}
