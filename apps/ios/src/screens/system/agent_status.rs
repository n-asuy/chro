//! workspace-layout/components/agent-status-menu.tsx as a sheet: chro's server
//! and release, the agent skill, and each agent CLI. Registering the command and installing
//! the skill write to the desktop computer, so the phone shows the commands
//! the desktop's web build shows.
use super::SystemContext;
use crate::screens::settings::components::{command_snippet, sheet_header, sheet_hint, spinner};
use crate::services::system::{
    agent_for_manifest_name, agent_install_guide, label_for_manifest_name, version_text, CliAgent,
    CliStatus, SystemService,
};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::icon;
use gpui::{
    div, prelude::*, px, AnyElement, App, Context, IntoElement, SharedString, Task, Window,
};
use std::time::Duration;

pub const RELEASES_URL: &str = "https://github.com/n-asuy/chro/releases";
pub const CLI_INSTALL_COMMAND: &str = "npm install -g @chro-ai/cli";
pub const SKILL_INSTALL_COMMAND: &str = "chro skill install";

pub struct AgentStatusSheet {
    context: SystemContext,
    service: SystemService,
    status: Option<CliStatus>,
    probing: bool,
    /// The command just copied, shown checked for 1.5 s.
    copied: Option<&'static str>,
    copied_reset: Option<Task<()>>,
}

impl AgentStatusSheet {
    pub fn new(context: SystemContext, cx: &mut Context<Self>) -> Self {
        let mut sheet = Self {
            service: SystemService::new(context.client.clone()),
            context,
            status: None,
            probing: false,
            copied: None,
            copied_reset: None,
        };
        sheet.refresh(cx);
        sheet
    }

    pub fn status(&self) -> Option<&CliStatus> {
        self.status.as_ref()
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.probing = true;
        cx.notify();
        let service = self.service.clone();
        cx.spawn(async move |this, cx| {
            let status = service.cli_status().await;
            this.update(cx, |sheet, cx| {
                sheet.probing = false;
                // A probe failure leaves what was shown before.
                if let Ok(status) = status {
                    sheet.status = Some(status);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn copy(&mut self, command: &'static str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(command.to_owned()));
        self.copied = Some(command);
        let timer = cx.background_executor().timer(Duration::from_millis(1500));
        self.copied_reset = Some(cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |sheet, cx| {
                if sheet.copied == Some(command) {
                    sheet.copied = None;
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn copyable(&self, command: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let handler = cx.listener(move |sheet, _, _, cx| sheet.copy(command, cx));
        command_snippet(
            SharedString::from(format!("copy-{command}")),
            command,
            self.copied == Some(command),
            Some(Box::new(handler)),
            cx,
        )
    }
}

/// `.asr`: a status row on one grid: the status icon column, then the title
/// line with its meta lines and command blocks under it.
fn status_row(
    first: bool,
    status: AnyElement,
    title: Vec<AnyElement>,
    meta: Vec<AnyElement>,
    cx: &App,
) -> AnyElement {
    let p = cx.palette();
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(8.))
        .px(px(16.))
        .py(px(12.))
        .when(!first, |row| {
            row.pt(px(11.)).border_t_1().border_color(p.muted)
        })
        .child(
            div()
                .w(px(17.))
                .h(px(20.))
                .flex()
                .items_center()
                .child(status),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .min_h(px(20.))
                        .text_style(TextStyle::new(15.).weight(500.))
                        .text_color(p.fg)
                        .children(title),
                )
                .children(meta),
        )
        .into_any_element()
}

/// `.meta`: "key: value" with the value darker.
fn meta_line(key: &str, value: &str, cx: &App) -> AnyElement {
    let p = cx.palette();
    let mut value_color = p.fg;
    value_color.a *= 0.8;
    div()
        .flex()
        .flex_row()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_style(TextStyle::new(12.5))
        .child(
            div()
                .flex_none()
                .text_color(p.t300)
                .child(format!("{key}: ")),
        )
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(value_color)
                .child(value.to_owned()),
        )
        .into_any_element()
}

fn meta_text(text: &str, wraps: bool, cx: &App) -> AnyElement {
    div()
        .text_style(TextStyle::new(12.5))
        .text_color(cx.palette().t300)
        .when(!wraps, |t| {
            t.whitespace_nowrap().overflow_hidden().text_ellipsis()
        })
        .child(text.to_owned())
        .into_any_element()
}

/// `.extl`: an external-link glyph with a 44pt target that does not widen the line.
fn external_link(id: impl Into<SharedString>, url: &'static str, cx: &App) -> AnyElement {
    let mut tint = cx.palette().t300;
    tint.a *= 0.6;
    div()
        .relative()
        .size(px(13.))
        .child(icon("external-link", 13., tint))
        .child(
            div()
                .id(id.into())
                .absolute()
                .top(px(-15.5))
                .left(px(-15.5))
                .size(px(44.))
                .on_click(move |_, _, cx| cx.open_url(url)),
        )
        .into_any_element()
}

fn trailing(text: String, mono: bool, cx: &App) -> AnyElement {
    let style = if mono {
        TextStyle::new(13.).mono()
    } else {
        TextStyle::new(13.)
    };
    div()
        .flex_none()
        .text_style(style)
        .text_color(cx.palette().t300)
        .whitespace_nowrap()
        .child(text)
        .into_any_element()
}

impl AgentStatusSheet {
    fn chro_row(&self, status: &CliStatus, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.palette().clone();
        let glyph = if status.update_available {
            icon("triangle-alert", 17., p.amber).into_any_element()
        } else {
            icon("circle-check", 17., p.emerald500).into_any_element()
        };
        let mut meta = vec![
            meta_line(
                "latest",
                status.latest_release.as_deref().unwrap_or("unknown"),
                cx,
            ),
            meta_text(
                "Install the chro CLI to drive tasks from your terminal:",
                false,
                cx,
            ),
        ];
        meta.push(self.copyable(CLI_INSTALL_COMMAND, cx));
        status_row(
            true,
            glyph,
            vec![
                crate::ui::glyphs::chro_symbol(15., p.fg).into_any_element(),
                div().child("chro").into_any_element(),
                external_link("chro-releases", RELEASES_URL, cx),
                div().flex_1().into_any_element(),
                trailing(format!("server {}", status.server_version), false, cx),
            ],
            meta,
            cx,
        )
    }

    fn skill_row(&self, cx: &mut Context<Self>) -> AnyElement {
        status_row(
            false,
            // The desktop's SkillRow has no status icon; the column stays so the rows share one edge.
            div().into_any_element(),
            vec![
                div().child("Agent skill").into_any_element(),
                div().flex_1().into_any_element(),
                trailing("chro skill".into(), true, cx),
            ],
            vec![
                meta_text("Teaches Claude Code and Codex to hand work to other sessions, wait for them, and answer their approvals through chro.", true, cx),
                meta_text("Run this in a terminal to install it:", false, cx),
                command_snippet("skill-install", SKILL_INSTALL_COMMAND, false, None, cx),
            ],
            cx,
        )
    }

    fn agent_row(&self, agent: &CliAgent, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.palette().clone();
        let label = label_for_manifest_name(&agent.name);
        let glyph = if agent.found {
            icon("circle-check", 17., p.emerald500)
        } else {
            icon("circle-x", 17., p.t300)
        };
        let mut title = Vec::new();
        if let Some(kind) = agent_for_manifest_name(&agent.name) {
            title.push(crate::ui::agent_logo::agent_logo(kind, 15., p.fg));
        }
        title.push(div().child(label).into_any_element());
        if let Some(kind) = agent_for_manifest_name(&agent.name) {
            title.push(external_link(
                SharedString::from(format!("guide-{}", agent.name)),
                agent_install_guide(kind),
                cx,
            ));
        }
        title.push(div().flex_1().into_any_element());
        title.push(trailing(
            version_text(agent.found, agent.version.as_deref()),
            false,
            cx,
        ));
        let mut meta = Vec::new();
        if agent.found {
            if let Some(path) = &agent.path {
                meta.push(meta_line("path", path, cx));
            }
            if let Some(source) = &agent.source {
                meta.push(meta_line("source", source, cx));
            }
        } else {
            meta.push(meta_text(&agent.install_hint, true, cx));
        }
        status_row(false, glyph.into_any_element(), title, meta, cx)
    }
}

impl Render for AgentStatusSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let sheets = self.context.shell.sheets.clone();
        let refresh = if self.probing {
            div()
                .size(px(44.))
                .flex()
                .items_center()
                .justify_center()
                .child(spinner("agent-status-probing", 16., p.t300))
                .into_any_element()
        } else {
            div()
                .id("agent-status-refresh")
                .size(px(44.))
                .flex()
                .items_center()
                .justify_center()
                .active(|s| s.opacity(0.6))
                .child(icon("rotate-ccw", 16., p.t300))
                .on_click(cx.listener(|sheet, _, _, cx| sheet.refresh(cx)))
                .into_any_element()
        };
        let header = sheet_header(
            "Agent status",
            None,
            vec![refresh],
            move |_, _, cx| sheets.update(cx, |sheets, cx| sheets.dismiss(cx)),
            cx,
        );
        let body = match self.status.clone() {
            Some(status) => {
                let mut rows = vec![self.chro_row(&status, cx), self.skill_row(cx)];
                rows.extend(status.agents.iter().map(|agent| self.agent_row(agent, cx)));
                div()
                    .id("agent-status-rows")
                    .max_h(px(560.))
                    .overflow_y_scroll()
                    .child(div().flex().flex_col().children(rows))
                    .into_any_element()
            }
            None => sheet_hint(
                if self.probing {
                    "Probing CLIs…"
                } else {
                    "No data."
                },
                cx,
            ),
        };
        crate::screens::settings::components::screen_root()
            .flex()
            .flex_col()
            .child(header)
            .child(body)
    }
}
