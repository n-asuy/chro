//! The edge's two-level settings menu, independently of the main settings UI.
use super::*;
use crate::edge::{self, chrome, model::SettingsPage, style as e};
use gpui::{Div, FontWeight, Stateful};

const CUSTOMIZE_PADDING: f32 = 4.0;
const CUSTOMIZE_ITEM_HEIGHT: f32 = 28.0;
const CUSTOMIZE_HEADING_HEIGHT: f32 = 24.0;
const CUSTOMIZE_SEPARATOR_HEIGHT: f32 = 9.0;

fn settings_glyph(name: &str, size: f32) -> gpui::Svg {
    chrome::glyph(name, size).text_color(e::ink())
}

fn group() -> Div {
    div()
        .pixel_snap_border()
        .p(px(3.0))
        .rounded(px(12.0))
        .bg(e::raised())
        .flex()
        .flex_col()
}

fn row(id: impl Into<gpui::ElementId>) -> Stateful<Div> {
    div()
        .pixel_snap_border()
        .id(id)
        .state_transition(gpui::StateTransition::none())
        .h(px(30.0))
        .flex_none()
        .px(px(8.0))
        .rounded(px(9.0))
        .flex()
        .items_center()
        .gap(px(9.0))
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
}

fn head(glyph: &str, title: impl Into<SharedString>) -> Div {
    div()
        .pixel_snap_border()
        .mx(px(4.0))
        .mb(px(10.0))
        .h(px(22.0))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(chrome::glyph_with_stroke(glyph, 16.0, e::MENU_HEAD_STROKE).text_color(e::ink()))
        .child(
            div()
                .pixel_snap_border()
                .flex_1()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child({
                    let title: SharedString = title.into();
                    title
                }),
        )
}

fn section(title: impl Into<SharedString>, first: bool) -> Div {
    div()
        .pixel_snap_border()
        .mx(px(4.0))
        // The source uses normal block margins: 2px collapses with the
        // header's 10px; the 6px bottom collapses with the group's 8px top.
        .mt(px(if first { 0.0 } else { 12.0 }))
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(e::secondary_ink())
        .child({
            let title: SharedString = title.into();
            title
        })
}

fn property(glyph: &str, title: impl Into<SharedString>) -> Div {
    div()
        .pixel_snap_border()
        .min_h(px(34.0))
        .px(px(8.0))
        .py(px(4.0))
        .flex()
        .items_center()
        .gap(px(9.0))
        .text_size(px(13.0))
        .child(settings_glyph(glyph, 15.0).text_color(e::secondary_ink()))
        .child(
            div()
                .pixel_snap_border()
                .flex_1()
                .font_weight(FontWeight::MEDIUM)
                .child({
                    let title: SharedString = title.into();
                    title
                }),
        )
}

impl ChroShell {
    /// Fades `fill` in while the control is active or hovered.
    fn edge_control_background(&self, key: &str, active: bool, fill: gpui::Rgba) -> gpui::Rgba {
        self.edge.animate(|a| {
            edge::animation::color(
                a,
                &format!("finite/control/{key}/background"),
                e::with_alpha(fill, if active { 1.0 } else { 0.0 }),
                edge::animation::Timing::new("ui-color", edge::animation::Curve::UiStandard),
            )
        })
    }
    fn edge_menu_row(
        &self,
        id: impl Into<gpui::ElementId>,
        key: String,
        active: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let hit = format!("control:{key}");
        let background = self.edge_control_background(
            &key,
            active || self.edge.pointer.as_deref() == Some(hit.as_str()),
            e::selected(),
        );
        row(id)
            .bg(background)
            .child(self.edge_measure(hit.clone()))
            .on_hover(cx.listener(move |shell, hover: &bool, _, cx| {
                if *hover {
                    shell.edge.pointer = Some(hit.clone());
                } else if shell.edge.pointer.as_deref() == Some(hit.as_str()) {
                    shell.edge.pointer = None;
                }
                cx.notify();
            }))
    }
    /// The lines the edge's customize popover shows: the left panel's menu,
    /// one level at a time. Collapsing every project folds the left panel's
    /// folders, which the edge list does not have, so the edge leaves it out.
    pub(super) fn edge_customize_lines(
        &self,
        submenu: Option<crate::sidebar_view::CustomizeSubmenu>,
        cx: &App,
    ) -> Vec<sidebar_customize::Line> {
        use sidebar_customize::{CustomizeAction, Item, Line};
        match submenu {
            Some(submenu) => self.customize_submenu_lines(submenu, cx),
            None => {
                let mut lines = self
                    .customize_main_lines(cx)
                    .into_iter()
                    .filter(|line| {
                        !matches!(
                            line,
                            Line::Item(Item {
                                action: CustomizeAction::CollapseAll,
                                ..
                            })
                        )
                    })
                    .collect::<Vec<_>>();
                if matches!(lines.last(), Some(Line::Separator)) {
                    lines.pop();
                }
                lines
            }
        }
    }

    /// Height of the popover for `submenu`, so it can be kept on screen.
    pub(super) fn edge_customize_height(
        &self,
        submenu: Option<crate::sidebar_view::CustomizeSubmenu>,
        cx: &App,
    ) -> f32 {
        let back = if submenu.is_some() {
            CUSTOMIZE_ITEM_HEIGHT
        } else {
            0.0
        };
        CUSTOMIZE_PADDING * 2.0
            + back
            + self
                .edge_customize_lines(submenu, cx)
                .iter()
                .map(|line| match line {
                    sidebar_customize::Line::Heading { .. } => CUSTOMIZE_HEADING_HEIGHT,
                    sidebar_customize::Line::Separator => CUSTOMIZE_SEPARATOR_HEIGHT,
                    sidebar_customize::Line::Item(_) => CUSTOMIZE_ITEM_HEIGHT,
                })
                .sum::<f32>()
    }

    /// Choosing an item: a submenu opens in place; anything else changes the
    /// list, which is rebuilt at once instead of waiting for the panel to
    /// close.
    pub(super) fn edge_customize_choose(
        &mut self,
        action: sidebar_customize::CustomizeAction,
        cx: &mut Context<Self>,
    ) {
        use sidebar_customize::CustomizeAction;
        match action {
            CustomizeAction::Open(submenu) => {
                self.edge.customize = Some(edge::model::Customize {
                    submenu: Some(submenu),
                });
                self.edge.pointer = None;
                cx.notify();
            }
            CustomizeAction::MarkAllRead => {
                self.apply_customize_action(action, cx);
                self.edge.customize = None;
                self.edge.held_list = None;
            }
            action => {
                self.apply_customize_action(action, cx);
                self.edge.held_list = None;
            }
        }
    }

    pub(super) fn edge_customize_content(&self, cx: &mut Context<Self>) -> AnyElement {
        use sidebar_customize::Line;
        let submenu = self.edge.customize.and_then(|menu| menu.submenu);
        let mut menu = div()
            .pixel_snap_border()
            .p(px(CUSTOMIZE_PADDING))
            .flex()
            .flex_col();
        if let Some(open) = submenu {
            // The submenu replaces the main items; its first row steps back.
            let title = self
                .customize_main_lines(cx)
                .into_iter()
                .find_map(|line| match line {
                    Line::Item(item)
                        if item.action == sidebar_customize::CustomizeAction::Open(open) =>
                    {
                        Some(item.label)
                    }
                    _ => None,
                })
                .unwrap_or_default();
            menu = menu.child(
                self.edge_menu_row("edge-customize-back", "customize/back".into(), false, cx)
                    .h(px(CUSTOMIZE_ITEM_HEIGHT))
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(icon("chevron-left", 14.0, e::secondary_ink()))
                    .child(div().pixel_snap_border().flex_1().child(title))
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.edge.customize = Some(edge::model::Customize::default());
                        shell.edge.pointer = None;
                        cx.notify();
                    })),
            );
        }
        for (index, line) in self
            .edge_customize_lines(submenu, cx)
            .into_iter()
            .enumerate()
        {
            menu = menu.child(match line {
                Line::Separator => div()
                    .pixel_snap_border()
                    .h(px(1.0))
                    .mx(px(4.0))
                    .my(px((CUSTOMIZE_SEPARATOR_HEIGHT - 1.0) / 2.0))
                    .bg(e::hairline())
                    .into_any_element(),
                Line::Heading { label, reset } => div()
                    .pixel_snap_border()
                    .h(px(CUSTOMIZE_HEADING_HEIGHT))
                    .flex()
                    .items_center()
                    .px(px(8.0))
                    .text_size(px(11.0))
                    .text_color(e::quiet_ink())
                    .child(div().pixel_snap_border().flex_1().child(label))
                    .when(reset, |heading| {
                        heading.child(
                            div()
                                .pixel_snap_border()
                                .id("edge-customize-reset")
                                .cursor_pointer()
                                .text_color(p::blue())
                                .hover(|style| style.opacity(0.8))
                                .child(self.edge_measure("control:customize/reset".into()))
                                .on_click(cx.listener(|shell, _, _, cx| {
                                    shell.edge_customize_choose(
                                        sidebar_customize::CustomizeAction::ResetFilters,
                                        cx,
                                    )
                                }))
                                .child(self.text(T::SidebarFiltersReset)),
                        )
                    })
                    .into_any_element(),
                Line::Item(item) => {
                    let opens = matches!(item.action, sidebar_customize::CustomizeAction::Open(_));
                    let action = item.action.clone();
                    self.edge_menu_row(
                        ("edge-customize-item", index),
                        format!("customize/{index}"),
                        false,
                        cx,
                    )
                    .h(px(CUSTOMIZE_ITEM_HEIGHT))
                    .gap(px(8.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::NORMAL)
                    .when_some(item.glyph, |row, glyph| {
                        row.child(icon(glyph, 14.0, e::tool_ink()))
                    })
                    .child(
                        div()
                            .pixel_snap_border()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(e::ink())
                            .child(item.label),
                    )
                    .when_some(item.value, |row, value| {
                        row.child(
                            div()
                                .pixel_snap_border()
                                .flex_none()
                                .text_size(px(11.5))
                                .text_color(e::quiet_ink())
                                .child(value),
                        )
                    })
                    .when(item.narrowing, |row| {
                        row.child(
                            div()
                                .pixel_snap_border()
                                .flex_none()
                                .size(px(6.0))
                                .rounded_full()
                                .bg(p::blue()),
                        )
                    })
                    .when(opens, |row| {
                        row.child(icon("chevron-right", 13.0, e::quiet_ink()))
                    })
                    .child(sidebar_customize::mark_element(item.mark))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        shell.edge_customize_choose(action.clone(), cx)
                    }))
                    .into_any_element()
                }
            });
        }
        menu.into_any_element()
    }

    fn edge_settings_page_row(
        &mut self,
        page: SettingsPage,
        glyph: &str,
        title: &'static str,
        value: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let background = self.edge.animate(|a| {
            edge::animation::color(
                a,
                &format!("finite/settings/row/{}/background", page.key()),
                e::with_alpha(
                    e::selected(),
                    if self.edge.settings_page == Some(page) {
                        1.0
                    } else {
                        0.0
                    },
                ),
                edge::animation::Timing::new("ui-color", edge::animation::Curve::UiStandard),
            )
        });
        row(SharedString::from(format!("edge-settings-{}", page.key())))
            .child(self.edge_measure(format!("settings:{}", page.key())))
            .bg(background)
            .on_hover(cx.listener(move |shell, hover: &bool, _, cx| {
                if *hover {
                    shell.edge.settings_page = Some(page);
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |shell, _, _, cx| {
                shell.edge.settings_page = Some(page);
                cx.notify();
            }))
            .child(settings_glyph(glyph, 16.0))
            .child(
                div()
                    .pixel_snap_border()
                    .flex_1()
                    .whitespace_nowrap()
                    .child({
                        let title: SharedString = title.into();
                        title
                    }),
            )
            .child(
                div()
                    .pixel_snap_border()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(e::secondary_ink())
                    .child(value),
            )
            .child(
                chrome::glyph_with_stroke("chevronright", 11.0, e::MENU_CHEVRON_STROKE)
                    .text_color(e::quiet_ink()),
            )
            .into_any_element()
    }

    pub(super) fn edge_settings_content(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let side = self.text(if self.edge.prefs.side == crate::edge::model::Side::Left {
            T::EdgeSettingsLeft
        } else {
            T::EdgeSettingsRight
        });
        let sounds = self.text(if self.edge.prefs.play_sounds {
            T::EdgeSettingsSoundsOn
        } else {
            T::EdgeSettingsSoundsOff
        });
        let language = self
            .draft_ui_state
            .get("chro:dictation-language")
            .and_then(serde_json::Value::as_str)
            .map(|code| edge::language::name(code, self.locale()).to_string())
            .unwrap_or_else(|| self.text(T::DictationLanguageAutomatic).to_string());
        let look = self.edge_settings_page_row(
            SettingsPage::Look,
            "palette",
            self.text(T::EdgeSettingsLook),
            format!("{side} · {sounds}"),
            cx,
        );
        let language = self.edge_settings_page_row(
            SettingsPage::Language,
            "globe",
            self.text(T::EdgeSettingsTalkLanguage),
            language,
            cx,
        );
        let ja = self.locale() == Locale::Ja;
        let voice_summary = self
            .dictation
            .voice
            .as_ref()
            .filter(|voice| voice.supported)
            .map(|voice| crate::dictation_flow::model_summary(&voice.model, voice.total_bytes, ja));
        let voice_model = voice_summary.map(|summary| {
            self.edge_settings_page_row(
                SettingsPage::VoiceModel,
                "download",
                self.text(T::EdgeSettingsVoiceModel),
                summary,
                cx,
            )
        });
        div()
            .pixel_snap_border()
            .pt(px(12.0))
            .px(px(12.0))
            .pb(px(10.0))
            .flex()
            .flex_col()
            .child(head("gear", self.text(T::EdgeToolbarSettings)))
            .child(group().child(look).child(language).children(voice_model))
            .child(
                self.edge_menu_row("edge-settings-main", "settings/main".into(), false, cx)
                    .mt(px(8.0))
                    .child(settings_glyph("externallink", 16.0))
                    .child(self.text(T::EdgeSettingsOpenChro))
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.show_in_main_window(ShellRoute::View("settings".into()), cx)
                    })),
            )
            .child(
                self.edge_menu_row("edge-settings-off", "settings/off".into(), false, cx)
                    .mt(px(2.0))
                    .child(settings_glyph("power", 16.0))
                    .child(self.text(T::EdgeSettingsTurnOff))
                    .on_click(cx.listener(|shell, _, _, cx| shell.toggle_edge_enabled(cx))),
            )
            .into_any_element()
    }

    pub(super) fn edge_settings_flyout(
        &mut self,
        page: SettingsPage,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut content = div()
            .pixel_snap_border()
            .pt(px(12.0))
            .px(px(12.0))
            .pb(px(10.0))
            .flex()
            .flex_col();
        if page == SettingsPage::VoiceModel {
            content = content
                .child(head("download", self.text(T::EdgeSettingsVoiceModel)))
                .child(self.edge_voice_model_page(cx));
        } else if page == SettingsPage::Language {
            let chosen = self
                .draft_ui_state
                .get("chro:dictation-language")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string();
            let mut options = group()
                .id("edge-language-scroll")
                .css_scroll_surface()
                .max_h(px(320.0))
                .overflow_y_scroll();
            let mut languages = vec![(
                String::new(),
                self.text(T::DictationLanguageAutomatic).to_string(),
            )];
            let offered = self.dictation.languages();
            languages.extend(
                edge::language::options(self.locale())
                    .iter()
                    .filter(|entry| offered.iter().any(|(code, _)| *code == entry.code))
                    .map(|entry| (entry.code.clone(), entry.label.clone())),
            );
            options = options.h(px(e::menu_scroll_height(languages.len())));
            for (index, (code, label)) in languages.into_iter().enumerate() {
                options = options.child(
                    self.edge_menu_row(
                        ("edge-language-option", index),
                        format!(
                            "language/{}",
                            if code.is_empty() {
                                "automatic"
                            } else {
                                code.as_str()
                            }
                        ),
                        chosen == code,
                        cx,
                    )
                    .child(div().pixel_snap_border().flex_1().child(label))
                    .child(
                        div()
                            .pixel_snap_border()
                            .w(px(14.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(chosen == code, |d| {
                                d.child(settings_glyph("sort-check", 14.0).text_color(e::ink()))
                            }),
                    )
                    .on_click(
                        cx.listener(move |shell, _, _, cx| shell.set_dictation_language(&code, cx)),
                    ),
                );
            }
            content = content
                .child(head("globe", self.text(T::EdgeSettingsTalkLanguage)))
                .child(options)
                .child(
                    div()
                        .pixel_snap_border()
                        .mx(px(4.0))
                        .mt(px(8.0))
                        .pt(px(2.0))
                        .pb(px(4.0))
                        .text_size(px(12.0))
                        .line_height(px(15.0))
                        .text_color(e::secondary_ink())
                        .child(self.text(T::DictationLanguageDescription)),
                );
        } else {
            let mut sides = div()
                .pixel_snap_border()
                .p(px(2.0))
                .rounded(px(9.0))
                .bg(e::surface())
                .flex();
            for (side, title) in [
                (crate::edge::model::Side::Left, T::EdgeSettingsLeft),
                (crate::edge::model::Side::Right, T::EdgeSettingsRight),
            ] {
                sides = sides.child(
                    div()
                        .pixel_snap_border()
                        .id(if side == crate::edge::model::Side::Left {
                            "edge-side-left"
                        } else {
                            "edge-side-right"
                        })
                        .state_transition(gpui::StateTransition::none())
                        .bg(self.edge_control_background(
                            if side == crate::edge::model::Side::Left {
                                "side/left"
                            } else {
                                "side/right"
                            },
                            self.edge.prefs.side == side,
                            // The selected segment is a control on the sunken track.
                            e::raised(),
                        ))
                        .h(px(24.0))
                        .px(px(9.0))
                        .rounded(px(7.0))
                        .text_size(px(12.0))
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_color(self.edge.animate(|a| {
                            edge::animation::color(
                                a,
                                &format!(
                                    "finite/control/side/{}/color",
                                    if side == crate::edge::model::Side::Left {
                                        "left"
                                    } else {
                                        "right"
                                    }
                                ),
                                if self.edge.prefs.side == side {
                                    e::ink()
                                } else {
                                    e::secondary_ink()
                                },
                                edge::animation::Timing::new(
                                    "ui-color",
                                    edge::animation::Curve::UiStandard,
                                ),
                            )
                        }))
                        .font_weight(if self.edge.prefs.side == side {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .child(self.text(title))
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            shell.edge.prefs.side = side;
                            shell.edge_save_preferences(cx);
                            shell.dock_edge_panel_frame(window, true, cx);
                            cx.notify();
                        })),
                );
            }
            let key = || {
                div()
                    .pixel_snap_border()
                    .min_w(px(20.0))
                    .h(px(20.0))
                    .px(px(5.0))
                    .rounded(px(6.0))
                    .bg(e::selected())
                    .text_color(e::secondary_ink())
                    .text_size(px(11.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child("⌥")
            };
            let shortcut = div()
                .pixel_snap_border()
                .flex()
                .items_center()
                .gap(px(4.0))
                .text_size(px(12.0))
                .text_color(e::secondary_ink())
                .child(key())
                .child(format!("x2 · {}", self.text(T::EdgeSettingsHold)))
                .child(key());
            let sounds = self.edge.prefs.play_sounds;
            let toggle_background = self.edge.animate(|a| {
                edge::animation::color(
                    a,
                    "finite/settings/sounds/background",
                    if sounds {
                        e::running()
                    } else {
                        crate::palette::input()
                    },
                    edge::animation::Timing::new("toggle-move", edge::animation::Curve::Ease),
                )
            });
            let target = if sounds { 16.0 } else { 0.0 };
            let toggle_translate = self.edge.animate(|a| {
                a.transition_precise(
                    "finite/settings/sounds/translate",
                    target,
                    target,
                    edge::animation::Timing::new("toggle-move", edge::animation::Curve::EdgeOut),
                )
            });
            let toggle = div()
                .pixel_snap_border()
                .id("edge-sound-toggle")
                .state_transition(gpui::StateTransition::none())
                .w(px(38.0))
                .h(px(22.0))
                .rounded_full()
                .relative()
                .flex_none()
                .bg(toggle_background)
                .child(
                    gpui::transformed(
                        div()
                            .pixel_snap_border()
                            .absolute()
                            .left(px(2.0))
                            .top(px(2.0))
                            .size(px(18.0))
                            .rounded_full()
                            .bg(crate::palette::control_knob())
                            .shadow(vec![gpui::BoxShadow {
                                color: e::with_alpha(gpui::black().into(), 0.3).into(),
                                offset: gpui::point(px(0.0), px(1.0)),
                                blur_radius: px(2.0),
                                spread_radius: px(0.0),
                                inset: false,
                            }]),
                    )
                    .css_axis_coordinates()
                    .translate_precise(gpui::point(toggle_translate, 0.0)),
                )
                .on_click(cx.listener(move |shell, _, _, cx| {
                    shell.edge.prefs.play_sounds = !sounds;
                    shell.edge_save_preferences(cx);
                    cx.notify();
                }));
            content = content
                .child(head("palette", self.text(T::EdgeSettingsLook)))
                .child(section(self.text(T::EdgeSettingsEdge), true))
                .child(
                    group()
                        .mt(px(8.0))
                        .child(property("edge", self.text(T::EdgeSettingsPosition)).child(sides)),
                )
                .child(section(self.text(T::EdgeSettingsKeyboard), false))
                .child(
                    group().mt(px(8.0)).child(
                        div()
                            .pixel_snap_border()
                            .px(px(8.0))
                            .py(px(4.0))
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                property("keyboard", self.text(T::EdgeSettingsShortcuts))
                                    .min_h(px(0.0))
                                    .p(px(0.0))
                                    .child(shortcut),
                            )
                            .child(
                                div()
                                    .pixel_snap_border()
                                    .pt(px(2.0))
                                    .pb(px(4.0))
                                    .text_size(px(12.0))
                                    .line_height(px(15.0))
                                    .text_color(e::secondary_ink())
                                    .child(self.text(T::EdgeSettingsShortcutsDescription)),
                            ),
                    ),
                )
                .child(section(self.text(T::EdgeSettingsSounds), false))
                .child(group().mt(px(8.0)).child(
                    property("speaker", self.text(T::EdgeSettingsPlaySounds)).child(toggle),
                ));
        }
        content.into_any_element()
    }

    /// The speech model's state and the one action that moves it forward,
    /// worded as in the main dictation settings.
    fn edge_voice_model_page(&mut self, cx: &mut Context<Self>) -> Div {
        // The edge is its own shell: without its own pump, a download started
        // in the main window would not move this page's progress.
        self.start_dictation_events(cx);
        let notice = self.voice_model_notice();
        let detail = |text: String| {
            div()
                .pixel_snap_border()
                .text_size(px(12.0))
                .line_height(px(15.0))
                .text_color(e::secondary_ink())
                .child(text)
        };
        div()
            .pixel_snap_border()
            .flex()
            .flex_col()
            .child(group().children(notice.action.map(|action| {
                self.edge_menu_row(
                    "edge-voice-model-action",
                    "voice-model/action".into(),
                    false,
                    cx,
                )
                .child(div().pixel_snap_border().flex_1().child(action))
                .on_click(cx.listener(|shell, _, _, cx| shell.voice_model_action(cx)))
            })))
            .child(
                div()
                    .pixel_snap_border()
                    .mx(px(4.0))
                    .mt(px(8.0))
                    .pt(px(2.0))
                    .pb(px(4.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(detail(notice.title).text_color(e::ink()))
                    .children(notice.detail.map(detail)),
            )
    }
}
