//! Settings › MCP (the SwiftUI app's McpPane.swift): the target agent, its
//! servers' connection status, and the JSON editor.
use super::components::{
    alert, card_line, error_line, loading_line, segmented_field, uppercase_label, GhostButton, Row,
    Section,
};
use super::SettingsSheet;
use crate::services::settings::{McpStatus, SaveState};
use crate::services::system::agent_display_name;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use gpui::{div, prelude::*, px, AnyElement, Context, IntoElement, SharedString};
use server_contract::BaseCodingAgent;

pub(super) fn pane(sheet: &mut SettingsSheet, cx: &mut Context<SettingsSheet>) -> Vec<AnyElement> {
    let p = cx.palette().clone();
    let model = sheet.model(cx);
    let state = model.state();
    let target = state.mcp_target();
    let mut children = Vec::new();
    if let Some(error) = &state.mcp_load_error {
        children.push(alert(Some("Failed to Load Settings"), error.clone(), cx));
    }
    if let SaveState::Failed(message) = &state.mcp_save {
        children.push(error_line(message.clone(), cx));
    }

    let this = cx.entity().downgrade();
    let targets = segmented_field(
        "mcp-target",
        BaseCodingAgent::ALL
            .into_iter()
            .map(|a| (a, SharedString::from(agent_display_name(a))))
            .collect(),
        &target,
        cx,
        {
            let model = model.clone();
            move |agent, _, cx| {
                let select = model.select_mcp_target(agent);
                this.update(cx, |sheet, cx| sheet.perform(select, cx)).ok();
            }
        },
    );
    children.push(
        Section::new(vec![Row::new("Target Agent")
            .description("Select which coding agent's MCP configuration to edit.")
            .first(true)
            .stacked()
            .control(targets)
            .render(cx)])
        .heading("Target Agent")
        .render(cx),
    );

    // Status.
    let supported = McpStatus::is_supported(target);
    let mut status_rows = Vec::new();
    if let Some(error) = &state.mcp_status_error {
        status_rows.push(card_line(true, vec![error_line(error.clone(), cx)], cx));
    }
    if !supported {
        status_rows.push(card_line(
            true,
            vec![div()
                .text_style(TextStyle::new(13.))
                .text_color(p.t300)
                .child(format!(
                    "Connection checks are not available for {}.",
                    agent_display_name(target)
                ))
                .into_any_element()],
            cx,
        ));
    } else if state.mcp_status_loading && state.mcp_status.is_none() {
        status_rows.push(card_line(
            true,
            vec![loading_line("mcp-checking", "Checking...", cx)],
            cx,
        ));
    } else if let Some(status) = &state.mcp_status {
        if status.servers.is_empty() && state.mcp_status_error.is_none() {
            status_rows.push(card_line(
                true,
                vec![div()
                    .text_style(TextStyle::new(12.))
                    .text_color(p.t300)
                    .child("No MCP servers configured.")
                    .into_any_element()],
                cx,
            ));
        }
        for (i, server) in status.servers.iter().enumerate() {
            status_rows.push(card_line(
                i == 0 && state.mcp_status_error.is_none(),
                vec![
                    div()
                        .flex_1()
                        .text_style(TextStyle::new(13.).weight(500.))
                        .text_color(p.fg)
                        .child(server.name.clone())
                        .into_any_element(),
                    connection_badge(server.connected, cx),
                ],
                cx,
            ));
        }
    }
    if let Some(checked) = state.mcp_checked_at {
        status_rows.push(card_line(
            false,
            vec![div()
                .text_style(TextStyle::new(11.))
                .text_color(p.t300)
                .child(format!("Last checked: {}", checked_label(checked)))
                .into_any_element()],
            cx,
        ));
    }
    let has_status = !status_rows.is_empty();
    let check = GhostButton::new(
        "mcp-check",
        if state.mcp_status_loading {
            "Checking..."
        } else {
            "Check Connection"
        },
    )
    .glyph("refresh-ccw", state.mcp_status_loading)
    .enabled(supported && !state.mcp_status_loading)
    .on_click({
        let model = model.clone();
        move |_, _, cx| {
            let check = model.check_mcp_status();
            cx.spawn(async move |_| check.await).detach();
        }
    })
    .render(cx);
    let mut status = Section::new(status_rows)
        .heading("MCP Server Connection Status")
        .action(check);
    // Before the first check there is nothing to report: the heading and its button stand alone.
    status.hide_card = !has_status;
    children.push(status.render(cx));

    // Configuration.
    let file = state.mcp_file.clone();
    let toml = file.as_ref().is_some_and(|f| f.is_toml);
    let field_label = if toml {
        "Server Configuration (JSON view)"
    } else {
        "Server Configuration (JSON)"
    };
    let this = cx.entity().downgrade();
    let reload = GhostButton::new("mcp-reload", "Reload")
        .bordered()
        .glyph("refresh-ccw", state.mcp_loading)
        .enabled(!state.mcp_loading)
        .on_click({
            let model = model.clone();
            let this = this.clone();
            move |_, _, cx| {
                let reload = model.load_mcp();
                this.update(cx, |sheet, cx| sheet.perform(reload, cx)).ok();
            }
        })
        .render(cx);
    let can_save = state.mcp_dirty()
        && state.mcp_validation.is_none()
        && !state.mcp_loading
        && state.mcp_save != SaveState::Saving;
    let save = GhostButton::new("mcp-save", "Save")
        .bordered()
        .glyph("save", state.mcp_save == SaveState::Saving)
        .enabled(can_save)
        .on_click({
            let model = model.clone();
            move |_, _, cx| {
                let save = model.save_mcp();
                this.update(cx, |sheet, cx| sheet.perform(save, cx)).ok();
            }
        })
        .render(cx);
    let mut border = p.border;
    border.a *= 0.9;
    let editable = !state.mcp_loading && file.is_some();
    sheet
        .mcp_editor
        .update(cx, |editor, _| editor.set_enabled(editable));
    let editor = div()
        .w_full()
        .px(px(10.))
        .py(px(8.))
        .rounded(px(6.))
        .bg(p.bg90)
        .border_1()
        .border_color(border)
        .text_style(TextStyle::new(12.).mono().line_height(1.45))
        .text_color(p.fg)
        .when(!editable, |e| e.opacity(0.6))
        .child(sheet.mcp_editor.clone());
    let body = div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .px(px(16.))
        .py(px(14.))
        .when(toml, |b| {
            b.child(
                div()
                    .text_style(TextStyle::new(12.).line_height(1.5))
                    .text_color(p.t300)
                    .child("Codex stores its configuration as TOML. The editor converts your changes automatically when saving."),
            )
        })
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(uppercase_label("Changes will be saved to", cx))
                        .child(
                            div()
                                .text_style(TextStyle::new(12.).mono())
                                .text_color(p.fg)
                                .child(file.as_ref().map(|f| f.config_path.clone()).unwrap_or_default()),
                        ),
                )
                .child(div().flex().flex_row().gap(px(6.)).child(reload).child(save)),
        )
        .child(uppercase_label(field_label, cx))
        .child(editor)
        .when_some(state.mcp_validation.clone(), |b, problem| {
            b.child(
                div()
                    .text_style(TextStyle::new(12.))
                    .text_color(p.destructive)
                    .child(problem),
            )
        });
    children.push(
        Section::new(vec![body.into_any_element()])
            .heading("MCP Server Configuration")
            .render(cx),
    );
    children
}

/// The emerald "Connected" or grey "Disconnected" badge.
fn connection_badge(connected: bool, cx: &gpui::App) -> AnyElement {
    let p = cx.palette();
    let emerald600: gpui::Hsla = gpui::rgb(0x059669).into();
    let (fill, edge, label) = if connected {
        let (mut fill, mut edge) = (p.emerald500, p.emerald500);
        fill.a = 0.2;
        edge.a = 0.4;
        (fill, edge, emerald600)
    } else {
        let mut edge = p.t300;
        edge.a = 0.4;
        (p.muted, edge, p.t300)
    };
    div()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(999.))
        .bg(fill)
        .border_1()
        .border_color(edge)
        .text_style(TextStyle::new(11.).weight(500.))
        .text_color(label)
        .child(if connected {
            "Connected"
        } else {
            "Disconnected"
        })
        .into_any_element()
}

/// The check's time, as the phone's locale writes a numeric date and time.
fn checked_label(at: std::time::SystemTime) -> String {
    let local: chrono::DateTime<chrono::Local> = at.into();
    local.format("%Y/%m/%d %H:%M:%S").to_string()
}
