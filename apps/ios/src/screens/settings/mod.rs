//! settings/settings-panel.tsx as a tall sheet: the pane list, then a pane in
//! the same sheet (the SwiftUI app's SettingsSheet.swift). An option list or
//! the accent picker replaces the sheet; going back returns to the same pane
//! with the same state.
mod agents;
mod beta;
pub mod components;
mod dictation;
mod mcp;
mod panes;

use crate::bridge::dictation::Dictation;
use crate::screens::system::{open_settings_with, SystemContext};
use crate::services::model::notify_on_change;
use crate::services::settings::{DeviceSettings, SettingsModel, SettingsPane, ThemeChoice};
use crate::theme::{Appearance, TextStyle, TextStyled, Theme, ThemeExt};
use crate::ui::text_area::TextArea;
use crate::ui::{icon, text};
use components::{done_button, option_row, sheet_header};
use fluid_ui::text_input::TextInput;
use gpui::{
    div, prelude::*, px, AnyElement, AnyView, App, ClickEvent, Context, Entity, IntoElement,
    SharedString, Window, WindowAppearance,
};
use server_contract::BaseCodingAgent;
use std::collections::HashMap;
use std::rc::Rc;

/// Applies the phone's theme choice; System follows the window's appearance.
pub fn apply_theme(choice: ThemeChoice, window: &Window, cx: &mut App) {
    let appearance = match choice {
        ThemeChoice::Light => Appearance::Light,
        ThemeChoice::Dark => Appearance::Dark,
        ThemeChoice::System => match window.appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Appearance::Dark,
            WindowAppearance::Light | WindowAppearance::VibrantLight => Appearance::Light,
        },
    };
    if cx.global::<Theme>().appearance != appearance {
        cx.set_global(Theme::new(appearance));
        cx.refresh_windows();
    }
}

/// What lives as long as Settings is open, across the option lists that
/// replace its sheet: the desktop's settings and the phone's own.
pub struct SettingsSession {
    pub context: SystemContext,
    pub model: SettingsModel,
    pub device: DeviceSettings,
}

impl SettingsSession {
    pub fn new(context: SystemContext, cx: &mut App) -> Entity<Self> {
        cx.new(|_| Self {
            model: SettingsModel::new(context.client.clone()),
            device: DeviceSettings::new(context.defaults.clone()),
            context,
        })
    }
}

/// The sheet: the pane list, or one pane.
pub struct SettingsSheet {
    pub(crate) session: Entity<SettingsSession>,
    pane: Option<SettingsPane>,
    /// Workspace › Merge commit message template.
    pub(crate) template: Entity<TextInput>,
    /// MCP › Server Configuration.
    pub(crate) mcp_editor: Entity<TextArea>,
    /// Agents: the rows the reader opened or closed (otherwise a row that
    /// differs from the defaults starts open).
    pub(crate) open_agents: HashMap<BaseCodingAgent, bool>,
}

impl SettingsSheet {
    pub fn new(
        session: Entity<SettingsSession>,
        pane: Option<SettingsPane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let model = session.read(cx).model.clone();
        let context = session.read(cx).context.clone();
        notify_on_change(model.changes(), cx);
        notify_on_change(context.flags.changes(), cx);
        notify_on_change(context.cloud.changes(), cx);
        let dictation = Dictation::shared(cx);
        cx.observe(&dictation, |_, _, cx| cx.notify()).detach();

        let state = model.state();
        let template = TextInput::build(cx, crate::services::settings::merge_template::DEFAULT);
        template.update(cx, |input, cx| {
            input.set_bare(true);
            input.set_content(state.template_draft.clone(), cx);
            let model = model.clone();
            input.set_on_change(move |text, _, _| model.edit_template(text.to_owned()));
        });
        let focus = template.read(cx).focus_handle();
        cx.on_blur(&focus, window, |this, _, cx| this.commit_template(cx))
            .detach();

        let mcp_editor = TextArea::build(cx);
        mcp_editor.update(cx, |editor, cx| {
            editor.set_content(state.mcp_text.clone(), cx);
            let model = model.clone();
            editor.set_on_change(move |text, _, _| model.edit_mcp(text.to_owned()));
        });

        let mut sheet = Self {
            session,
            pane: None,
            template,
            mcp_editor,
            open_agents: HashMap::new(),
        };
        if let Some(pane) = pane {
            sheet.open(pane, cx);
        }
        sheet
    }

    pub(crate) fn model(&self, cx: &App) -> SettingsModel {
        self.session.read(cx).model.clone()
    }

    pub(crate) fn context(&self, cx: &App) -> SystemContext {
        self.session.read(cx).context.clone()
    }

    pub(crate) fn device(&self, cx: &App) -> DeviceSettings {
        self.session.read(cx).device.clone()
    }

    pub fn pane(&self) -> Option<SettingsPane> {
        self.pane
    }

    /// Opens a pane and loads what it shows.
    pub fn open(&mut self, pane: SettingsPane, cx: &mut Context<Self>) {
        self.pane = Some(pane);
        if pane == SettingsPane::General {
            // The languages the recognizer reads decide whether Dictation shows.
            Dictation::shared(cx)
                .update(cx, |dictation, cx| dictation.load(cx))
                .detach();
        }
        let load = self.model(cx).load(pane);
        cx.spawn(async move |this, cx| {
            load.await;
            // The fields show what was loaded, unless the reader started editing.
            this.update(cx, |this, cx| this.sync_fields(cx)).ok();
        })
        .detach();
        cx.notify();
    }

    /// Puts the model's template and MCP text into their fields when they differ.
    pub(crate) fn sync_fields(&mut self, cx: &mut Context<Self>) {
        let state = self.model(cx).state();
        if self.template.read(cx).content() != state.template_draft {
            self.template.update(cx, |input, cx| {
                input.set_content(state.template_draft.clone(), cx)
            });
        }
        if self.mcp_editor.read(cx).content() != state.mcp_text {
            self.mcp_editor.update(cx, |editor, cx| {
                editor.set_content(state.mcp_text.clone(), cx)
            });
        }
    }

    fn commit_template(&mut self, cx: &mut Context<Self>) {
        let commit = self.model(cx).commit_template();
        cx.spawn(async move |_, _| commit.await).detach();
    }

    /// Runs a model operation; the fields follow its result.
    pub(crate) fn perform(
        &self,
        work: impl std::future::Future<Output = ()> + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            work.await;
            this.update(cx, |this, cx| this.sync_fields(cx)).ok();
        })
        .detach();
    }

    fn close(&self, cx: &mut App) {
        let sheets = self.session.read(cx).context.shell.sheets.clone();
        sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
    }

    /// `.set-root`: one group of pane rows.
    fn pane_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.palette().clone();
        let this = cx.entity().downgrade();
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(sheet_header(
                "Settings",
                None,
                Vec::new(),
                {
                    let this = this.clone();
                    move |_, _, cx| {
                        this.update(cx, |this, cx| this.close(cx)).ok();
                    }
                },
                cx,
            ))
            .child(
                div()
                    .id("settings-panes")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .mx(px(16.))
                            .mt(px(6.))
                            .mb(px(24.))
                            .rounded(px(16.))
                            .bg(p.bg)
                            .border_1()
                            .border_color(components::card_border(&p))
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .children(SettingsPane::ALL.into_iter().enumerate().map(
                                |(i, pane)| {
                                    div()
                                        .id(SharedString::from(format!(
                                            "settings-pane-{}",
                                            pane.id()
                                        )))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .h(px(48.))
                                        .pl(px(18.))
                                        .pr(px(12.))
                                        .when(i > 0, |row| {
                                            row.border_t_1().border_color(Self::list_separator(&p))
                                        })
                                        .active(|s| s.bg(p.pressed))
                                        .child(
                                            div()
                                                .flex_1()
                                                .text_style(TextStyle::new(15.))
                                                .text_color(p.fg)
                                                .child(pane.title()),
                                        )
                                        .child(icon("chevron-right", 17., p.t400))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| this.open(pane, cx)),
                                        )
                                },
                            )),
                    ),
            )
            .into_any_element()
    }

    fn list_separator(p: &crate::theme::Palette) -> gpui::Hsla {
        let mut color = p.border;
        color.a *= 0.6;
        color
    }

    /// The pane's header: back to the list, the pane's name centred, Done.
    fn pane_header(&self, title: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.palette().clone();
        let this = cx.entity().downgrade();
        div()
            .relative()
            .min_h(px(48.))
            .pl(px(4.))
            .pr(px(8.))
            .pt(px(2.))
            .pb(px(6.))
            .flex()
            .items_center()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_style(text::SHEET_TITLE)
                    .text_color(p.fg)
                    .child(title),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(
                        div()
                            .id("settings-back")
                            .flex()
                            .flex_row()
                            .items_center()
                            .min_w(px(44.))
                            .min_h(px(44.))
                            .pl(px(2.))
                            .pr(px(6.))
                            .text_color(p.primary)
                            .active(|s| s.opacity(0.6))
                            .child(icon("chevron-left-sw2_2", 24., p.primary))
                            .child(div().text_style(TextStyle::new(15.)).child("Settings"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pane = None;
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .child(done_button(
                        move |_, _, cx| {
                            this.update(cx, |this, cx| this.close(cx)).ok();
                        },
                        cx,
                    )),
            )
            .into_any_element()
    }

    /// Replaces the sheet with an option list; picking or going back returns to `pane`.
    pub(crate) fn present_options(
        &self,
        pane: SettingsPane,
        title: &str,
        groups: OptionGroups,
        selected: Option<String>,
        on_pick: impl Fn(String, &mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.clone();
        let sheet = OptionSheet {
            session,
            pane,
            title: title.to_uppercase().into(),
            groups,
            selected,
            on_pick: Rc::new(on_pick),
        };
        let view: AnyView = cx.new(|_| sheet).into();
        let sheets = self.session.read(cx).context.shell.sheets.clone();
        sheets.update(cx, |sheets, cx| sheets.present(view, false, cx));
    }
}

impl Render for SettingsSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(pane) = self.pane else {
            return components::screen_root()
                .size_full()
                .child(self.pane_list(cx));
        };
        let body = match pane {
            SettingsPane::General => panes::general(self, cx),
            SettingsPane::Appearance => panes::appearance(self, cx),
            SettingsPane::Workspace => panes::workspace(self, window, cx),
            SettingsPane::Editor => panes::editor(self, cx),
            SettingsPane::Notifications => panes::notifications(self, cx),
            SettingsPane::Mcp => mcp::pane(self, cx),
            SettingsPane::Agents => agents::pane(self, cx),
        };
        let mut children = vec![components::pane_header(
            pane.title(),
            pane.description(),
            cx,
        )];
        children.extend(body);
        components::screen_root()
            .size_full()
            .flex()
            .flex_col()
            .child(self.pane_header(pane.title(), cx))
            .child(components::pane_column(
                SharedString::from(format!("settings-{}", pane.id())),
                children,
            ))
    }
}

/// `(id, label)` options, in groups with a separator between them.
type OptionGroups = Vec<Vec<(String, String)>>;

/// What picking an option does.
type OnPick = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// The option list of a settings select (the mock's `setselect` sheet).
struct OptionSheet {
    session: Entity<SettingsSession>,
    pane: SettingsPane,
    title: SharedString,
    groups: OptionGroups,
    selected: Option<String>,
    on_pick: OnPick,
}

impl OptionSheet {
    fn back(&self) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let (session, pane) = (self.session.clone(), self.pane);
        move |_, window, cx| open_settings_with(session.clone(), Some(pane), window, cx)
    }
}

impl Render for OptionSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let back = self.back();
        let done = self.back();
        let back_glyph = div()
            .id("options-back")
            .size(px(44.))
            .flex()
            .items_center()
            .justify_center()
            .active(|s| s.opacity(0.6))
            .on_click(back)
            .child(icon("chevron-left-sw2_2", 22., p.primary));
        let mut rows: Vec<AnyElement> = Vec::new();
        for (g, group) in self.groups.iter().enumerate() {
            if g > 0 {
                rows.push(div().h(px(1.)).my(px(4.)).bg(p.muted).into_any_element());
            }
            for (id, label) in group {
                let checked = self.selected.as_deref() == Some(id.as_str());
                let (id, on_pick, session, pane) = (
                    id.clone(),
                    self.on_pick.clone(),
                    self.session.clone(),
                    self.pane,
                );
                rows.push(option_row(
                    SharedString::from(format!("option-{id}")),
                    label.clone(),
                    checked,
                    cx,
                    move |_, window, cx| {
                        on_pick(id.clone(), window, cx);
                        open_settings_with(session.clone(), Some(pane), window, cx);
                    },
                ));
            }
        }
        components::screen_root()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .min_h(px(48.))
                    .pl(px(4.))
                    .pr(px(8.))
                    .pt(px(2.))
                    .pb(px(6.))
                    .child(back_glyph)
                    .child(
                        div()
                            .flex_1()
                            .text_style(TextStyle::new(12.).weight(600.))
                            .text_color(p.t300)
                            .child(self.title.clone()),
                    )
                    .child(done_button(done, cx)),
            )
            .child(
                div()
                    .id("options")
                    .max_h(px(520.))
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .px(px(8.))
                            .pt(px(4.))
                            .pb(px(8.))
                            .children(rows),
                    ),
            )
    }
}
