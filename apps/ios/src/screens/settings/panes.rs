//! General, Appearance, Workspace, Editor and Notifications (the SwiftUI
//! app's SettingsPanes.swift).
use super::components::{error_line, select_button, switch, GhostButton, Row, Section};
use super::{apply_theme, beta, dictation, SettingsSheet};
use crate::screens::system::{open_settings_with, run_notifications};
use crate::services::settings::{
    editor_choices, DeviceSettings, Language, SaveState, SettingsPane, ThemeChoice, DEFAULT_ACCENT,
};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::icon;
use fluid_ui::color_picker::{ColorPicker, Hsva};
use gpui::{
    div, prelude::*, px, AnyElement, AnyView, App, Context, Entity, Hsla, IntoElement, Rgba, Task,
    Window,
};
use std::time::Duration;

pub(super) fn general(
    sheet: &mut SettingsSheet,
    cx: &mut Context<SettingsSheet>,
) -> Vec<AnyElement> {
    let state = sheet.model(cx).state();
    let language = state.preferences.map(|p| p.language);
    let model = sheet.model(cx);
    let this = cx.entity().downgrade();
    let picker = select_button(
        "settings-language",
        language.unwrap_or(Language::En).label(),
        state.preferences.is_some(),
        cx,
        move |_, _, cx| {
            let model = model.clone();
            this.update(cx, |sheet, cx| {
                // The phone's own text is English only, so Japanese is listed only while the desktop uses it.
                let options: Vec<(String, String)> = [Language::En, Language::Ja]
                    .into_iter()
                    .filter(|l| *l == Language::En || Some(*l) == language)
                    .map(|l| (l.id().to_owned(), l.label().to_owned()))
                    .collect();
                sheet.present_options(
                    SettingsPane::General,
                    "Language",
                    vec![options],
                    language.map(|l| l.id().to_owned()),
                    move |id, _, cx| {
                        if let Some(picked) = Language::from_id(&id) {
                            let save = model.set_language(picked);
                            cx.spawn(async move |_| save.await).detach();
                        }
                    },
                    cx,
                );
            })
            .ok();
        },
    );
    let mut children = vec![Section::new(vec![Row::new("Display Language")
        .description("Switch the display language of the application.")
        .first(true)
        .control(picker)
        .render(cx)])
    .render(cx)];
    children.extend(dictation::section(cx));
    children.push(beta::section(sheet, cx));
    if let Some(error) = state.preferences_error {
        children.push(error_line(error, cx));
    }
    children
}

pub(super) fn appearance(
    sheet: &mut SettingsSheet,
    cx: &mut Context<SettingsSheet>,
) -> Vec<AnyElement> {
    let device = sheet.device(cx);
    let choice = device.theme();
    let this = cx.entity().downgrade();
    let theme = select_button("settings-theme", choice.label(), true, cx, {
        let device = device.clone();
        move |_, _, cx| {
            let device = device.clone();
            this.update(cx, |sheet, cx| {
                sheet.present_options(
                    SettingsPane::Appearance,
                    "Theme",
                    vec![ThemeChoice::ORDER
                        .into_iter()
                        .map(|t| (t.id().to_owned(), t.label().to_owned()))
                        .collect()],
                    Some(choice.id().to_owned()),
                    move |id, window, cx| {
                        if let Some(picked) = ThemeChoice::from_id(&id) {
                            device.set_theme(picked);
                            apply_theme(picked, window, cx);
                        }
                    },
                    cx,
                );
            })
            .ok();
        }
    });
    let accent = sheet.model(cx).state().accent;
    let model = sheet.model(cx);
    let accent_hex = accent.clone().unwrap_or_else(|| DEFAULT_ACCENT.to_owned());
    let session = sheet.session.clone();
    let shown_hex = accent_hex.clone();
    let well = accent_well(&shown_hex, cx, move |window, cx| {
        let view: AnyView = cx
            .new(|cx| AccentSheet::new(session.clone(), &accent_hex, window, cx))
            .into();
        let sheets = session.read(cx).context.shell.sheets.clone();
        sheets.update(cx, |sheets, cx| sheets.present(view, false, cx));
    });
    let control = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .when(accent.is_some(), |row| {
            let model = model.clone();
            row.child(
                GhostButton::new("accent-reset", "Reset")
                    .on_click(move |_, _, cx| {
                        let reset = model.set_accent(None);
                        cx.spawn(async move |_| reset.await).detach();
                    })
                    .render(cx),
            )
        })
        .child(well);
    vec![Section::new(vec![
        Row::new("Theme")
            .description("Color theme for the whole application. System follows your OS setting.")
            .first(true)
            .control(theme)
            .render(cx),
        Row::new("Accent color")
            .description("Pick an accent color. The whole UI derives from it and stays legible in light and dark.")
            .control(control)
            .render(cx),
    ])
    .render(cx)]
}

/// `#rrggbb` as a colour.
fn parse_hex(hex: &str) -> Option<Hsla> {
    let value = u32::from_str_radix(hex.trim_start_matches('#'), 16).ok()?;
    (hex.trim_start_matches('#').len() == 6).then(|| gpui::rgb(value).into())
}

fn hex(color: Hsla) -> String {
    let rgba: Rgba = color.into();
    let channel = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}",
        channel(rgba.r),
        channel(rgba.g),
        channel(rgba.b)
    )
}

/// The 36pt accent swatch; tapping opens the colour picker.
fn accent_well(hex: &str, cx: &App, open: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
    let p = cx.palette();
    let mut edge = p.border;
    edge.a *= 0.4;
    div()
        .id("accent-well")
        .size(px(44.))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(36.))
                .rounded(px(8.))
                .bg(parse_hex(hex).unwrap_or(p.primary))
                .border_1()
                .border_color(edge),
        )
        .on_click(move |_, window, cx| open(window, cx))
        .into_any_element()
}

/// The accent picker in place of Settings; Done returns to Appearance. A
/// change is saved a quarter second after the colour stops moving.
struct AccentSheet {
    session: Entity<super::SettingsSession>,
    picker: Entity<ColorPicker>,
    pending: Option<Task<()>>,
}

impl AccentSheet {
    fn new(
        session: Entity<super::SettingsSession>,
        accent: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial = Hsva::parse_hex(accent).unwrap_or(Hsva::from_rgb8(12, 108, 190, 1.));
        let picker = ColorPicker::build(cx, initial);
        let this = cx.entity().downgrade();
        picker.update(cx, |picker, _| {
            picker.set_on_change(move |color, _, cx| {
                this.update(cx, |sheet, cx| sheet.changed(color, cx)).ok();
            });
        });
        Self {
            session,
            picker,
            pending: None,
        }
    }

    fn changed(&mut self, color: Hsla, cx: &mut Context<Self>) {
        let model = self.session.read(cx).model.clone();
        let hex = hex(color);
        let timer = cx.background_executor().timer(Duration::from_millis(250));
        self.pending = Some(cx.spawn(async move |_, _| {
            timer.await;
            model.set_accent(Some(hex)).await;
        }));
    }
}

impl Render for AccentSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.clone();
        let back = move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            open_settings_with(session.clone(), Some(SettingsPane::Appearance), window, cx)
        };
        let done = back.clone();
        super::components::screen_root()
            .flex()
            .flex_col()
            .child(super::components::sheet_header(
                "Accent color",
                Some(Box::new(back)),
                Vec::new(),
                done,
                cx,
            ))
            .child(div().px(px(16.)).pb(px(8.)).child(self.picker.clone()))
    }
}

pub(super) fn workspace(
    sheet: &mut SettingsSheet,
    window: &mut Window,
    cx: &mut Context<SettingsSheet>,
) -> Vec<AnyElement> {
    let p = cx.palette().clone();
    let state = sheet.model(cx).state();
    let preferences = state.preferences;
    let model = sheet.model(cx);
    let hidden = {
        let model = model.clone();
        switch(
            "switch-hidden-directories",
            preferences.is_some_and(|p| p.show_hidden_entries),
            preferences.is_some(),
            cx,
            move |on, _, cx| {
                let save = model.set_show_hidden_entries(on);
                cx.spawn(async move |_| save.await).detach();
            },
        )
    };
    let nest = {
        let model = model.clone();
        switch(
            "switch-nest-delegations",
            state.nest_delegations.unwrap_or(true),
            state.nest_delegations.is_some(),
            cx,
            move |on, _, cx| {
                let save = model.set_nest_delegations(on);
                cx.spawn(async move |_| save.await).detach();
            },
        )
    };
    let this = cx.entity().downgrade();
    let reset = GhostButton::new("template-reset", "Reset to default")
        .size(12.)
        .on_click(move |_, window, cx| {
            this.update(cx, |sheet, cx| {
                window.blur(cx);
                let reset = sheet.model(cx).reset_template();
                sheet.perform(reset, cx);
            })
            .ok();
        })
        .render(cx);
    let focused = sheet.template.read(cx).focus_handle().is_focused(window);
    let field = div()
        .min_h(px(72.))
        .px(px(12.))
        .py(px(8.))
        .rounded(px(8.))
        .bg(p.bg90)
        .border_1()
        .border_color(if focused {
            p.primary
        } else {
            super::components::select_border(&p)
        })
        .text_style(TextStyle::new(13.))
        .text_color(p.fg)
        .child(sheet.template.clone());
    let status: Option<AnyElement> = match state.template_save {
        SaveState::Saved => Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .text_color(gpui::rgb(0x059669))
                .child(icon("check", 12., gpui::rgb(0x059669).into()))
                .child(div().text_style(TextStyle::new(12.)).child("Saved"))
                .into_any_element(),
        ),
        SaveState::Failed(message) => Some(error_line(message, cx)),
        SaveState::Idle | SaveState::Saving => None,
    };
    let mut children = vec![
        Section::new(vec![
            Row::new("Hidden directories")
                .description("Show dot-prefixed folders in the Files file tree.")
                .first(true)
                .control(hidden)
                .render(cx),
            Row::new("Nest delegated sessions")
                .description("List sessions started with chro session delegate under the session that delegated them in the left panel.")
                .control(nest)
                .render(cx),
        ])
        .render(cx),
        Section::new(vec![Row::new("Merge commit message template")
            .description("Template for the commit message when merging task changes. Available tokens: {{title}}, {{task_short_id}}, {{task_id}}, {{description}}, {{description_block}}")
            .first(true)
            .control(reset)
            .extra(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(field)
                    .children(status),
            )
            .render(cx)])
        .heading("Merge commit message template")
        .render(cx),
    ];
    if let Some(error) = state.preferences_error {
        children.push(error_line(error, cx));
    }
    children
}

pub(super) fn editor(
    sheet: &mut SettingsSheet,
    cx: &mut Context<SettingsSheet>,
) -> Vec<AnyElement> {
    let device = sheet.device(cx);
    let font_size = device.editor_font_size();
    let state = sheet.model(cx).state();
    let line_height = state
        .line_height
        .unwrap_or(editor_choices::DEFAULT_LINE_HEIGHT);
    let this = cx.entity().downgrade();
    let size_select = select_button(
        "settings-font-size",
        editor_choices::font_size_label(font_size),
        true,
        cx,
        {
            let this = this.clone();
            move |_, _, cx| {
                let device = device.clone();
                this.update(cx, |sheet, cx| {
                    sheet.present_options(
                        SettingsPane::Editor,
                        "",
                        vec![editor_choices::FONT_SIZES
                            .into_iter()
                            .map(|s| (s.to_string(), editor_choices::font_size_label(s)))
                            .collect()],
                        Some(font_size.to_string()),
                        move |id, _, _| {
                            if let Ok(size) = id.parse() {
                                device.set_editor_font_size(size);
                            }
                        },
                        cx,
                    );
                })
                .ok();
            }
        },
    );
    let model = sheet.model(cx);
    let height_select = select_button(
        "settings-line-height",
        editor_choices::line_height_label(line_height),
        state.line_height.is_some(),
        cx,
        move |_, _, cx| {
            let model = model.clone();
            this.update(cx, |sheet, cx| {
                let label = editor_choices::line_height_label;
                sheet.present_options(
                    SettingsPane::Editor,
                    "",
                    vec![editor_choices::LINE_HEIGHTS
                        .into_iter()
                        .map(|h| (label(h), label(h)))
                        .collect()],
                    Some(label(line_height)),
                    move |id, _, cx| {
                        if let Ok(value) = id.parse() {
                            let save = model.set_line_height(value);
                            cx.spawn(async move |_| save.await).detach();
                        }
                    },
                    cx,
                );
            })
            .ok();
        },
    );
    vec![Section::new(vec![
        Row::new("Font Size")
            .description("Font size in pixels for the editor content.")
            .first(true)
            .control(size_select)
            .render(cx),
        Row::new("Line Height")
            .description("Line height multiplier for the editor content.")
            .control(height_select)
            .render(cx),
    ])
    .render(cx)]
}

/// Kept on this phone; the run notifier (`screens::system::run_notifications`) reads them.
pub(super) fn notifications(
    sheet: &mut SettingsSheet,
    cx: &mut Context<SettingsSheet>,
) -> Vec<AnyElement> {
    let device = sheet.device(cx);
    let enabled = device.switch(DeviceSettings::NOTIFICATIONS_ENABLED);
    let on_complete = device.switch(DeviceSettings::NOTIFY_ON_TASK_COMPLETE);
    let on_input = device.switch(DeviceSettings::NOTIFY_ON_INPUT_NEEDED);
    let this = cx.entity().downgrade();
    let toggle = |key: &'static str| {
        let device = device.clone();
        let this = this.clone();
        move |on: bool, _: &mut Window, cx: &mut App| {
            device.set_switch(key, on);
            if on {
                // iOS shows nothing until it was asked once.
                run_notifications::ask_permission_if_undetermined(cx);
            }
            this.update(cx, |_, cx| cx.notify()).ok();
        }
    };
    vec![Section::new(vec![
        Row::new("Enable Notifications")
            .description("Allow chro to show desktop notifications.")
            .first(true)
            .control(switch(
                "switch-notifications",
                enabled,
                true,
                cx,
                toggle(DeviceSettings::NOTIFICATIONS_ENABLED),
            ))
            .render(cx),
        Row::new("Agent Task Complete")
            .description("Notify when an agent finishes while the app is in the background.")
            .disabled(!enabled)
            .control(switch(
                "switch-task-complete",
                enabled && on_complete,
                enabled,
                cx,
                toggle(DeviceSettings::NOTIFY_ON_TASK_COMPLETE),
            ))
            .render(cx),
        Row::new("Agent Waiting for Answer")
            .description("Notify when an agent asks a question and starts waiting for your answer while the app is in the background.")
            .disabled(!enabled)
            .control(switch(
                "switch-input-needed",
                enabled && on_input,
                enabled,
                cx,
                toggle(DeviceSettings::NOTIFY_ON_INPUT_NEEDED),
            ))
            .render(cx),
    ])
    .render(cx)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_colours_round_trip_through_hex() {
        assert_eq!(hex(parse_hex("#0c6cbe").unwrap()), "#0c6cbe");
        assert_eq!(parse_hex("nope"), None);
    }
}
