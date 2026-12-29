//! Settings › Agents (agent-list.tsx): the agent CLIs the desktop detected, the
//! ones it did not, and the chro CLI. Launch arguments and pi credentials stay
//! on the desktop: the server refuses them to phones.
use super::components::{
    alert, badge, command_snippet, error_line, loading_line, row_separator, switch, GhostButton,
    Row, Section,
};
use super::SettingsSheet;
use crate::services::settings::SettingsState;
use crate::services::system::{
    agent_display_name, agent_install_guide, detected, executable_version, AgentRow,
};
use crate::theme::{Palette, TextStyle, TextStyled, ThemeExt};
use crate::ui::agent_logo::agent_logo;
use crate::ui::icon;
use gpui::{div, prelude::*, px, AnyElement, App, Context, IntoElement, SharedString};
use server_contract::BaseCodingAgent;

/// The npm command the desktop's web build shows; registering the bundled
/// command writes to the desktop computer and stays there.
pub const CLI_INSTALL_COMMAND: &str = "npm install -g @chro-ai/cli";

const TILE: f32 = 28.;

pub(super) fn pane(sheet: &mut SettingsSheet, cx: &mut Context<SettingsSheet>) -> Vec<AnyElement> {
    let state = sheet.model(cx).state();
    let mut children = Vec::new();
    if let Some(error) = &state.default_agent_error {
        children.push(alert(
            Some("Unable to load the agent profile."),
            error.clone(),
            cx,
        ));
    }
    if state.question_tool_load_error {
        children.push(alert(
            None,
            "Could not load launch arguments. Saved values may be missing below.",
            cx,
        ));
    }
    children.push(installed(sheet, &state, cx));
    if let Some(missing) = state
        .cli_status
        .as_ref()
        .map(|s| s.missing_agents())
        .filter(|m| !m.is_empty())
    {
        children.push(missing_section(missing, cx));
    }
    children.push(
        Section::new(vec![Row::new("Shell command")
            .first(true)
            .extra(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_style(TextStyle::new(12.).line_height(1.5))
                            .text_color(cx.palette().t300)
                            .child("Install the CLI from npm to drive tasks from your terminal:"),
                    )
                    .child(command_snippet("cli-install", CLI_INSTALL_COMMAND, false, None, cx)),
            )
            .render(cx)])
        .heading("Chro CLI")
        .description("Use `chro` from your terminal to create tasks, read logs, and merge runs. The command links to this app, so it updates with it.")
        .render(cx),
    );
    children
}

/// `divide-y`: rows with a hairline between them.
fn divided(rows: Vec<AnyElement>, p: &Palette) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .children(rows.into_iter().enumerate().map(|(i, row)| {
            div()
                .py(px(12.))
                .when(i > 0, |r| {
                    r.pt(px(11.)).border_t_1().border_color(row_separator(p))
                })
                .child(row)
        }))
        .into_any_element()
}

/// `AgentIcon`: the agent's logo in a bordered tile.
fn tile(agent: BaseCodingAgent, faded: bool, p: &Palette) -> AnyElement {
    let mut fill = p.bg;
    fill.a *= 0.5;
    let mut edge = p.border;
    edge.a *= 0.5;
    div()
        .size(px(TILE))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .bg(fill)
        .border_1()
        .border_color(edge)
        .when(faded, |t| t.opacity(0.7))
        .child(agent_logo(agent, 16., p.fg))
        .into_any_element()
}

fn guide_button(agent: BaseCodingAgent, id: &str, cx: &App) -> AnyElement {
    let p = cx.palette();
    div()
        .id(SharedString::from(format!("{id}-{agent}")))
        .size(px(44.))
        .flex()
        .items_center()
        .justify_center()
        .active(|s| s.opacity(0.6))
        .child(icon("external-link", 14., p.t300))
        .on_click(move |_, _, cx| cx.open_url(agent_install_guide(agent)))
        .into_any_element()
}

fn installed(
    sheet: &mut SettingsSheet,
    state: &SettingsState,
    cx: &mut Context<SettingsSheet>,
) -> AnyElement {
    let p = cx.palette().clone();
    let rows = state.cli_status.as_ref().map(|s| s.installed_agents());
    let model = sheet.model(cx);
    let refresh = GhostButton::new("agents-refresh", "Refresh")
        .glyph("refresh-ccw", state.cli_loading)
        .enabled(!state.cli_loading)
        .on_click(move |_, _, cx| {
            let refresh = model.refresh_cli();
            cx.spawn(async move |_| refresh.await).detach();
        })
        .render(cx);
    // The 44pt Refresh already sets the rows off from the heading.
    let heading = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .text_style(TextStyle::new(14.).weight(600.))
                        .text_color(p.fg)
                        .child("Installed"),
                )
                .when_some(rows.as_ref().map(Vec::len), |h, count| {
                    h.child(badge(detected(count), cx))
                }),
        )
        .child(refresh);
    let mut column = div().flex().flex_col().px(px(2.)).child(heading);
    if state.cli_error {
        column = column.child(error_line("Unable to read agent CLI status.", cx));
    }
    if rows.is_none() && state.cli_loading {
        column = column.child(loading_line("agents-probing", "Probing agent CLIs...", cx));
    }
    if let Some(rows) = rows {
        let built = rows
            .into_iter()
            .map(|row| installed_row(sheet, row, state, cx))
            .collect();
        column = column.child(divided(built, &p));
    }
    column.into_any_element()
}

fn installed_row(
    sheet: &mut SettingsSheet,
    row: AgentRow,
    state: &SettingsState,
    cx: &mut Context<SettingsSheet>,
) -> AnyElement {
    let p = cx.palette().clone();
    let agent = row.kind;
    let question_tool = state.question_tool.as_ref().and_then(|q| q.is_on(agent));
    // A row that differs from the defaults starts open, so an override is never hidden.
    let open = sheet
        .open_agents
        .get(&agent)
        .copied()
        .unwrap_or(question_tool == Some(false));
    let identity = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.))
        .child(tile(agent, false, &p))
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_style(TextStyle::new(14.))
                        .text_color(p.fg)
                        .child(agent_display_name(agent)),
                )
                .child(
                    div()
                        .text_style(TextStyle::new(11.).mono())
                        .text_color(p.t300)
                        .child(row.status.name.clone()),
                ),
        );
    let is_default = state.default_agent == Some(agent);
    let enabled = !state.default_agent_busy;
    let model = sheet.model(cx);
    let default_button = div()
        .id(SharedString::from(format!("default-{agent}")))
        .min_h(px(44.))
        .flex()
        .items_center()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .px(px(10.))
                .min_h(px(32.))
                .rounded(px(6.))
                .when(is_default, |b| b.bg(p.muted))
                .text_style(TextStyle::new(12.5).weight(500.))
                .text_color(if enabled { p.fg } else { p.disabled_foreground })
                .when(is_default, |b| b.child(icon("check", 12., p.fg)))
                .child(if is_default { "Default" } else { "Set default" }),
        )
        .when(enabled && !is_default, |b| {
            b.on_click(move |_, _, cx| {
                let save = model.set_default_agent(agent);
                let workspace = crate::screens::sessions::store::active(cx);
                cx.spawn(async move |cx| {
                    if save.await {
                        if let Some(workspace) = workspace {
                            let agent = crate::services::composer::AgentKind(agent.to_string());
                            workspace.update(cx, |w, cx| w.set_default_agent(agent, cx));
                        }
                    }
                })
                .detach();
            })
        });
    let disclosure = div()
        .id(SharedString::from(format!("disclose-{agent}")))
        .size(px(44.))
        .flex()
        .items_center()
        .justify_center()
        .active(|s| s.opacity(0.6))
        .child(icon(
            if open { "chevron-up" } else { "chevron-down" },
            14.,
            p.t300,
        ))
        .on_click(cx.listener(move |sheet, _, _, cx| {
            sheet.open_agents.insert(agent, !open);
            cx.notify();
        }));
    let controls = div()
        .flex()
        .flex_row()
        .items_center()
        .mr(px(-8.))
        .child(default_button)
        .child(guide_button(agent, "docs", cx))
        .child(disclosure);
    let line = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .child(identity)
        .child(controls);
    let mut column = div().flex().flex_col().gap(px(12.)).child(line);
    if open {
        column = column.child(details(sheet, &row, question_tool, state, cx));
    }
    column.into_any_element()
}

fn details(
    sheet: &mut SettingsSheet,
    row: &AgentRow,
    question_tool: Option<bool>,
    state: &SettingsState,
    cx: &mut Context<SettingsSheet>,
) -> AnyElement {
    let p = cx.palette().clone();
    let agent = row.kind;
    let mut fill = p.muted;
    fill.a *= 0.2;
    let executable = div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .px(px(12.))
        .py(px(8.))
        .rounded(px(6.))
        .bg(fill)
        .when_some(row.status.path.clone(), |field, path| {
            field.child(
                div()
                    .text_style(TextStyle::new(12.).mono())
                    .text_color(p.fg)
                    .child(path),
            )
        })
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(icon("circle-check", 14., p.emerald500))
                .child(
                    div()
                        .text_style(TextStyle::new(12.).mono())
                        .text_color(p.t300)
                        .child(executable_version(row.status.version.as_deref())),
                ),
        );
    let mut column = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .pl(px(TILE + 12.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_style(TextStyle::new(12.))
                        .text_color(p.t300)
                        .child("Executable"),
                )
                .child(executable),
        );
    if let Some(on) = question_tool {
        let model = sheet.model(cx);
        let this = cx.entity().downgrade();
        let toggle = switch(
            SharedString::from(format!("ask-questions-{agent}")),
            on,
            true,
            cx,
            move |on, _, cx| {
                this.update(cx, |sheet, _| {
                    sheet.open_agents.insert(agent, true);
                })
                .ok();
                let save = model.set_question_tool(on, agent);
                cx.spawn(async move |_| save.await).detach();
            },
        );
        column = column.child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(16.))
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_style(TextStyle::new(12.))
                                        .text_color(p.fg)
                                        .child("Ask questions"),
                                )
                                .child(
                                    div()
                                        .text_style(TextStyle::new(12.).line_height(1.5))
                                        .text_color(p.t300)
                                        .child("Claude confirms with multiple-choice questions. The run waits until you answer."),
                                ),
                        )
                        .child(toggle),
                )
                .when_some(state.question_tool_error(agent).map(str::to_owned), |c, error| {
                    c.child(error_line(error, cx))
                }),
        );
    }
    column.into_any_element()
}

fn missing_section(missing: Vec<AgentRow>, cx: &mut Context<SettingsSheet>) -> AnyElement {
    let p = cx.palette().clone();
    let rows = missing
        .into_iter()
        .map(|row| {
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(12.))
                .mr(px(-8.))
                .child(tile(row.kind, true, &p))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h(px(TILE))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_style(TextStyle::new(14.))
                                .text_color(p.t300)
                                .child(agent_display_name(row.kind)),
                        )
                        .child(
                            // A phone has no hover to read a cut hint by, so it wraps.
                            div()
                                .text_style(TextStyle::new(11.).mono())
                                .text_color(p.t300)
                                .child(row.status.install_hint.clone()),
                        ),
                )
                .child(
                    div()
                        .mt(px(-8.))
                        .child(guide_button(row.kind, "install-guide", cx)),
                )
                .into_any_element()
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .px(px(2.))
        .child(
            div()
                .text_style(TextStyle::new(14.).weight(600.))
                .text_color(p.t300)
                .child("Not detected"),
        )
        .child(divided(rows, &p))
        .into_any_element()
}
