//! Settings surface backed by the persisted application settings document.

use crate::motion::{
    PopupSide, SurfaceMotionExt as _, SurfaceStore, TweenExt as _, POPUP_DURATION,
};
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{div, px, AnyElement, ClickEvent, Window};

use ui_core::i18n::{Locale, MessageKey as M, TranslationKey as T};
use ui_core::ThemeMode;

use crate::document_selection::DocumentParent as _;
use crate::icons::icon;
use crate::palette as p;
use crate::services::{EditorConfigState, NotificationConfigState, PreferencesState};

/// Shared settings typography and density tokens, anchored to the sidebar and
/// session chrome (13px rows, 12px descriptions/controls, 11px metadata/code).
pub(crate) const SETTINGS_PAGE_TITLE_SIZE: f32 = 16.0;
pub(crate) const SETTINGS_PAGE_TITLE_LINE_HEIGHT: f32 = 22.0;
pub(crate) const SETTINGS_SECTION_TITLE_SIZE: f32 = 13.0;
pub(crate) const SETTINGS_SECTION_TITLE_LINE_HEIGHT: f32 = 18.0;
pub(crate) const SETTINGS_ROW_TITLE_SIZE: f32 = 13.0;
pub(crate) const SETTINGS_ROW_TITLE_LINE_HEIGHT: f32 = 18.0;
pub(crate) const SETTINGS_DESCRIPTION_SIZE: f32 = 12.0;
pub(crate) const SETTINGS_DESCRIPTION_LINE_HEIGHT: f32 = 17.0;
pub(crate) const SETTINGS_CONTROL_TEXT_SIZE: f32 = 12.0;
pub(crate) const SETTINGS_META_SIZE: f32 = 11.0;
pub(crate) const SETTINGS_META_LINE_HEIGHT: f32 = 16.0;

pub(crate) const SETTINGS_SECTION_GAP: f32 = 20.0;
pub(crate) const SETTINGS_CARD_RADIUS: f32 = 12.0;
pub(crate) const SETTINGS_ROW_PADDING_X: f32 = 16.0;
pub(crate) const SETTINGS_ROW_PADDING_Y: f32 = 13.0;
pub(crate) const SETTINGS_CONTROL_HEIGHT: f32 = 32.0;
pub(crate) const SETTINGS_BUTTON_HEIGHT: f32 = 28.0;
pub(crate) const SETTINGS_MENU_TOP: f32 = 50.0;

pub(crate) fn settings_page_header(
    title: impl Into<gpui::SharedString>,
    description: Option<gpui::SharedString>,
) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(3.0))
        .document_child(
            div()
                .text_size(px(SETTINGS_PAGE_TITLE_SIZE))
                .line_height(px(SETTINGS_PAGE_TITLE_LINE_HEIGHT))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(p::text())
                .document_child(title.into()),
        )
        .when_some(description, |header, description| {
            header.document_child(
                div()
                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                    .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                    .text_color(p::muted())
                    .document_child(description),
            )
        })
}

type SettingsClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut gpui::App)>;
type SettingsFontSizeClick = Rc<dyn Fn(u8, &ClickEvent, &mut Window, &mut gpui::App)>;
type SettingsLineHeightClick = Rc<dyn Fn(f32, &ClickEvent, &mut Window, &mut gpui::App)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsMenu {
    Language,
    Theme,
    EditorFontSize,
    EditorLineHeight,
    McpTarget,
    DefaultAgent,
    DefaultModel,
    DefaultReasoning,
    QuitBehavior,
    RunLocation,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SettingsSection {
    #[default]
    General,
    Appearance,
    Workspace,
    Editor,
    Notifications,
    Mcp,
    Mobile,
    Agents,
    /// Where sessions run, and the remote hosts while their beta is on.
    CloudLocations,
    Connections,
    Plugins,
    Developer,
}

impl SettingsSection {
    pub const ALL: [(Self, &'static str, Option<T>); 12] = [
        (Self::General, "general", Some(T::SettingsTabsGeneral)),
        (
            Self::Appearance,
            "appearance",
            Some(T::SettingsTabsAppearance),
        ),
        (Self::Workspace, "workspace", Some(T::SettingsTabsWorkspace)),
        (Self::Editor, "editor", Some(T::SettingsTabsEditor)),
        (
            Self::Notifications,
            "notifications",
            Some(T::SettingsTabsNotifications),
        ),
        (Self::Mobile, "mobile", Some(T::SettingsTabsMobile)),
        (Self::Mcp, "mcp", Some(T::SettingsTabsMcp)),
        (Self::Agents, "agents", Some(T::SettingsTabsAgents)),
        (
            Self::CloudLocations,
            "cloud-locations",
            Some(T::SettingsTabsCloudLocations),
        ),
        (
            Self::Connections,
            "connections",
            Some(T::SettingsTabsConnections),
        ),
        (Self::Plugins, "plugins", None),
        (Self::Developer, "developer", Some(T::SettingsTabsDeveloper)),
    ];
    pub fn label(self, locale: Locale) -> &'static str {
        let (_, _, key) = Self::ALL
            .iter()
            .find(|(section, _, _)| *section == self)
            .expect("registered settings pane");
        key.map_or_else(
            || crate::automations::intake::localized(locale, "プラグイン", "Plugins"),
            |key| locale.original_text(key),
        )
    }
    /// The section's name in links and on the command line.
    pub fn key(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(section, _, _)| *section == self)
            .map(|(_, key, _)| *key)
            .expect("registered settings pane")
    }
    pub fn from_control(control: &str) -> Option<Self> {
        if matches!(control, "cloud" | "locations") {
            return Some(Self::CloudLocations);
        }
        if control == LEGACY_BACKEND_KEY {
            return Some(Self::Developer);
        }
        Self::ALL
            .iter()
            .find(|(_, key, _)| *key == control)
            .map(|(section, _, _)| *section)
    }
}

/// `chro://settings/backend` and `settings:backend` from before the section
/// was split up; they open Developer, where the runtime's status now lives.
const LEGACY_BACKEND_KEY: &str = "backend";

pub struct SettingsCallbacks {
    pub on_general: SettingsClick,
    pub on_appearance: SettingsClick,
    pub on_workspace: SettingsClick,
    pub on_editor: SettingsClick,
    pub on_notifications: SettingsClick,
    pub on_mobile: SettingsClick,
    pub on_mcp: SettingsClick,
    pub on_agents: SettingsClick,
    pub on_cloud_locations: SettingsClick,
    pub on_connections: SettingsClick,
    pub on_plugins: SettingsClick,
    pub on_developer: SettingsClick,
    pub on_language_menu_toggle: SettingsClick,
    pub on_theme_menu_toggle: SettingsClick,
    pub on_font_size_menu_toggle: SettingsClick,
    pub on_line_height_menu_toggle: SettingsClick,
    pub on_menu_dismiss: SettingsClick,
    pub on_language_en: SettingsClick,
    pub on_language_ja: SettingsClick,
    pub on_show_hidden_entries: SettingsClick,
    pub on_nest_delegations: SettingsClick,
    pub on_session_icons: SettingsClick,
    pub on_inbox_results: SettingsClick,
    pub on_system: SettingsClick,
    pub on_light: SettingsClick,
    pub on_dark: SettingsClick,
    pub on_font_size: SettingsFontSizeClick,
    pub on_line_height: SettingsLineHeightClick,
    pub on_notifications_enabled: SettingsClick,
    pub on_task_complete: SettingsClick,
    pub on_input_needed: SettingsClick,
}

pub struct SettingsPanels {
    pub measurement: AnyElement,
    pub dictation: AnyElement,
    pub agents: AnyElement,
    /// Settings › 一般 › バックグラウンドと起動.
    pub background: AnyElement,
    pub cloud_locations: AnyElement,
    /// Settings › 接続.
    pub connections: AnyElement,
    pub plugins: AnyElement,
    pub plugin_dialog: Option<AnyElement>,
    /// Settings › 開発用: the runtime's status and the background previews.
    pub local_runtime: AnyElement,
    pub appearance_error: Option<AnyElement>,
    pub diagnostics: AnyElement,
    pub feature_flags: AnyElement,
    pub developer_flags: AnyElement,
    pub merge: AnyElement,
    pub mobile: AnyElement,
    pub mcp: AnyElement,
    pub onboarding: AnyElement,
    pub pi_credentials: AnyElement,
    pub worktrees: AnyElement,
}

#[allow(clippy::too_many_arguments)]
pub fn settings_pane(
    surfaces: &SurfaceStore,
    narrow: bool,
    active_section: SettingsSection,
    theme: ThemeMode,
    editor_config: &EditorConfigState,
    preferences: &PreferencesState,
    nest_delegations: bool,
    session_icons: bool,
    inbox_results: bool,
    notification_config: &NotificationConfigState,
    menu_open: Option<SettingsMenu>,
    callbacks: SettingsCallbacks,
    panels: SettingsPanels,
) -> AnyElement {
    let SettingsPanels {
        measurement,
        dictation,
        agents,
        background,
        cloud_locations,
        connections,
        plugins,
        plugin_dialog,
        local_runtime,
        appearance_error,
        diagnostics,
        feature_flags,
        developer_flags,
        merge,
        mobile,
        mcp,
        onboarding,
        pi_credentials,
        worktrees,
    } = panels;
    let SettingsCallbacks {
        on_general,
        on_appearance,
        on_workspace,
        on_editor,
        on_notifications,
        on_mobile,
        on_mcp,
        on_agents,
        on_cloud_locations,
        on_connections,
        on_plugins,
        on_developer,
        on_language_menu_toggle,
        on_theme_menu_toggle,
        on_font_size_menu_toggle,
        on_line_height_menu_toggle,
        on_menu_dismiss,
        on_language_en,
        on_language_ja,
        on_show_hidden_entries,
        on_nest_delegations,
        on_session_icons,
        on_inbox_results,
        on_system,
        on_light,
        on_dark,
        on_font_size,
        on_line_height,
        on_notifications_enabled,
        on_task_complete,
        on_input_needed,
    } = callbacks;
    let preferences_value = preferences.current();
    let locale = match preferences_value.map(|value| value.language) {
        Some(backend_protocol::LanguagePreference::Ja) => Locale::Ja,
        Some(backend_protocol::LanguagePreference::En) | None => Locale::En,
    };
    let preferences_loading = matches!(preferences, PreferencesState::Loading(_));
    let preferences_error = match preferences {
        PreferencesState::Failed { error, .. } => Some(error.clone()),
        PreferencesState::NotLoaded | PreferencesState::Loading(_) | PreferencesState::Ready(_) => {
            None
        }
    };
    let config = editor_config.current().cloned().unwrap_or_default();
    let editor_loading = matches!(editor_config, EditorConfigState::Loading(None));
    let editor_error = match editor_config {
        EditorConfigState::Failed { error, .. } => Some(error.clone()),
        EditorConfigState::NotLoaded
        | EditorConfigState::Loading(_)
        | EditorConfigState::Ready(_) => None,
    };
    let notifications = notification_config.current().cloned().unwrap_or_default();
    let notification_loading = matches!(notification_config, NotificationConfigState::Loading(_));
    let notification_error = match notification_config {
        NotificationConfigState::Failed { error, .. } => Some(error.clone()),
        NotificationConfigState::NotLoaded
        | NotificationConfigState::Loading(_)
        | NotificationConfigState::Ready(_) => None,
    };
    let language_menu_open = menu_open == Some(SettingsMenu::Language);
    let theme_menu_open = menu_open == Some(SettingsMenu::Theme);
    let font_size_menu_open = menu_open == Some(SettingsMenu::EditorFontSize);
    let line_height_menu_open = menu_open == Some(SettingsMenu::EditorLineHeight);
    let content = div()
        .id("settings-pane-scroll")
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(SETTINGS_SECTION_GAP))
        .px(px(28.0))
        .py(px(22.0))
        .when(
            matches!(
                active_section,
                SettingsSection::General | SettingsSection::Workspace
            ),
            |root| {
                root.document_child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(SETTINGS_SECTION_GAP))
                        .document_child(settings_page_header(
                            if active_section == SettingsSection::General {
                                locale.original_text(T::SettingsTabsGeneral)
                            } else {
                                locale.original_text(T::SettingsTabsWorkspace)
                            },
                            None,
                        ))
                        .when_some(preferences_error, |section, error| {
                            section.document_child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.0))
                                    .rounded(px(8.0))
                                    .border_1()
                                    .border_color(p::error_alpha(0.3))
                                    .bg(p::error_bg())
                                    .px(px(14.0))
                                    .py(px(10.0))
                                    .document_child(
                                        div()
                                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(p::error_text())
                                            .document_child(locale.original_text(
                                                if matches!(preferences, PreferencesState::Failed { saving: true, .. }) { T::PreferencesSaveErrorTitle } else { T::PreferencesLoadErrorTitle },
                                            )),
                                    )
                                    .document_child(
                                        div()
                                            .text_size(px(SETTINGS_META_SIZE))
                                            .line_height(px(SETTINGS_META_LINE_HEIGHT))
                                            .text_color(p::error_text())
                                            .document_child(error),
                                    ),
                            )
                        })
                        .document_child(
                            div()
                                .w_full()
                                .relative()
                                .flex()
                                .flex_col()
                                .rounded(px(SETTINGS_CARD_RADIUS))
                                .border_1()
                                .border_color(p::card_border_alpha(0.35))
                                .bg(p::card_bg())
                                .when(active_section == SettingsSection::General, |card| {
                                    card.document_child(
                                        div()
                                            .w_full()
                                            .px(px(SETTINGS_ROW_PADDING_X))
                                            .py(px(SETTINGS_ROW_PADDING_Y))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(20.0))
                                            .when(preferences_loading, |row| row.opacity(0.6))
                                            .document_child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .document_child(
                                                        div()
                                                            .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                                                            .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                                                            .font_weight(gpui::FontWeight::MEDIUM)
                                                            .text_color(p::text())
                                                            .document_child(locale.original_text(
                                                                T::LanguageCardTitle,
                                                            )),
                                                    )
                                                    .document_child(
                                                        div()
                                                            .mt(px(2.0))
                                                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                                            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                                            .text_color(p::muted())
                                                            .document_child(locale.original_text(
                                                                T::LanguageCardDescription,
                                                            )),
                                                    ),
                                            )
                                            .document_child(laid("settings.language-menu",
                                                div()
                                                    .id("display-language")
                                                    .w(px(156.0))
                                                    .h(px(SETTINGS_CONTROL_HEIGHT))
                                                    .flex_none()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(10.0))
                                                    .px(px(10.0))
                                                    .rounded(px(6.0))
                                                    .border_1()
                                                    .border_color(p::card_border_alpha(0.4))
                                                    .bg(p::canvas())
                                                    .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
                                                    .text_color(p::text())
                                                    .when(!preferences_loading, |control| {
                                                        control
                                                            .cursor_pointer()
                                                            .hover(|style| {
                                                                style
                                                                    .border_color(p::muted())
                                                                    .bg(p::hover())
                                                            })
                                                            .active(|style| style.bg(p::pressed()))
                                                            .on_click(on_language_menu_toggle)
                                                    })
                                                    .document_child(match preferences_value
                                                        .map(|value| value.language)
                                                    {
                                                        Some(
                                                            backend_protocol::LanguagePreference::Ja,
                                                        ) => "日本語",
                                                        Some(
                                                            backend_protocol::LanguagePreference::En,
                                                        )
                                                        | None => "English",
                                                    })
                                                    .document_child(icon(
                                                        if language_menu_open {
                                                            "chevron-up"
                                                        } else {
                                                            "chevron-down"
                                                        },
                                                        13.0,
                                                        p::muted(),
                                                    )),
                                            )),
                                    )
                                })
                                .when(active_section == SettingsSection::Workspace, |card| {
                                    card.document_child(laid("settings.preference:hidden-entries", settings_toggle_row(
                                        "preferences-hidden-entries",
                                        locale.original_text(T::HiddenFilesCardTitle),
                                        locale.original_text(T::HiddenFilesCardDescription),
                                        preferences_value
                                            .is_some_and(|value| value.show_hidden_entries),
                                        preferences_loading || preferences_value.is_none(),
                                        false,
                                        on_show_hidden_entries,
                                    )))
                                })
                                .when(active_section == SettingsSection::Workspace, |card| {
                                    card.document_child(laid("settings.preference:nest-delegations", settings_toggle_row(
                                        "preferences-nest-delegations",
                                        locale.original_text(T::NestDelegationsCardTitle),
                                        locale.original_text(T::NestDelegationsCardDescription),
                                        nest_delegations,
                                        false,
                                        true,
                                        on_nest_delegations,
                                    )))
                                })
                                .when(active_section == SettingsSection::Workspace, |card| {
                                    card.document_child(settings_toggle_row(
                                        "preferences-session-icons",
                                        locale.original_text(T::SessionIconsCardTitle),
                                        locale.original_text(T::SessionIconsCardDescription),
                                        session_icons, false, true, on_session_icons,
                                    ))
                                })
                                .when(active_section == SettingsSection::Workspace, |card| {
                                    card.document_child(settings_toggle_row(
                                        "preferences-inbox-results",
                                        locale.original_text(T::InboxResultsCardTitle),
                                        locale.original_text(T::InboxResultsCardDescription),
                                        inbox_results, false, true, on_inbox_results,
                                    ))
                                })
                                .when(active_section == SettingsSection::General, |card| {
                                    card.document_child(
                                        div()
                                            .w_full()
                                            .px(px(SETTINGS_ROW_PADDING_X))
                                            .py(px(SETTINGS_ROW_PADDING_Y))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .border_t_1()
                                            .border_color(p::card_border_alpha(0.3))
                                            .document_child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .document_child(
                                                        div()
                                                            .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                                                            .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                                                            .font_weight(gpui::FontWeight::MEDIUM)
                                                            .text_color(p::text())
                                                            .document_child(locale.original_text(
                                                                T::AppVersionCardTitle,
                                                            )),
                                                    )
                                                    .document_child(
                                                        div()
                                                            .mt(px(2.0))
                                                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                                            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                                            .text_color(p::muted())
                                                            .document_child(locale.original_text(
                                                                T::AppVersionCardDescription,
                                                            )),
                                                    ),
                                            )
                                            .document_child(
                                                div()
                                                    .font_family(p::MONO_FONT)
                                                    .text_size(px(SETTINGS_META_SIZE))
                                                    .line_height(px(SETTINGS_META_LINE_HEIGHT))
                                                    .text_color(p::muted())
                                                    .document_child(format!(
                                                        "v{}",
                                                        crate::product::version()
                                                    )),
                                            ),
                                    )
                                })
                                .children(
                                    surfaces.render(
                                        "settings-language",
                                        (active_section == SettingsSection::General && language_menu_open).then_some(()),
                                        POPUP_DURATION,
                                        |()| {
                                            laid(
                                                format!("{CONTENT}.language.menu"),
                                                div()
                                                .id("language-menu")
                                                .absolute()
                                                .right(px(SETTINGS_ROW_PADDING_X))
                                                .top(px(SETTINGS_MENU_TOP))
                                                .w(px(188.0))
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.0))
                                                .p(px(4.0))
                                                .rounded(px(8.0))
                                                .border_1()
                                                .border_color(p::card_border_alpha(0.5))
                                                .bg(p::card_bg())
                                                .shadow_lg()
                                                .on_click(|_event, _window, cx| cx.stop_propagation())
                                                .document_child(
                                                    div()
                                                        .px(px(8.0))
                                                        .py(px(4.0))
                                                        .text_size(px(SETTINGS_META_SIZE))
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .text_color(p::muted())
                                                        .document_child(locale.original_text(T::LanguageFieldLabel)),
                                                )
                                                .document_child(div().mx(px(4.0)).h(px(1.0)).bg(p::card_border()))
                                                .document_child(laid("settings.language:en", settings_menu_row(
                                                    "language-en".into(),
                                                    "English".into(),
                                                    preferences_value.is_some_and(|value| {
                                                        value.language == backend_protocol::LanguagePreference::En
                                                    }),
                                                    on_language_en,
                                                )))
                                                .document_child(laid("settings.language:ja", settings_menu_row(
                                                    "language-ja".into(),
                                                    "日本語".into(),
                                                    preferences_value.is_some_and(|value| {
                                                        value.language == backend_protocol::LanguagePreference::Ja
                                                    }),
                                                    on_language_ja,
                                                )))
                                                .popup_motion(PopupSide::Bottom),
                                            )
                                        },
                                    )
                                ),
                        ),
                )
            },
        )
        .when(preferences_loading && matches!(active_section, SettingsSection::General | SettingsSection::Workspace), |root| root.document_child(div().text_size(px(SETTINGS_DESCRIPTION_SIZE)).text_color(p::muted()).document_child(locale.original_text(T::LoadingMessage))))
        .when(active_section == SettingsSection::General, |root| {
            root.document_child(background)
                .document_child(feature_flags)
                .document_child(dictation)
        })
        .when(active_section == SettingsSection::Workspace, |root| {
            root.document_child(merge)
        })
        .when(active_section == SettingsSection::Mobile, |root| root.document_child(mobile))
        .when(active_section == SettingsSection::Mcp, |root| {
            root.document_child(mcp)
        })
        .when(active_section == SettingsSection::Agents, |root| {
            root.document_child(agents)
        })
        .when(active_section == SettingsSection::Agents, |root| {
            root.document_child(pi_credentials)
        })
        .when(active_section == SettingsSection::Plugins, |root| root.document_child(plugins))
        .when(active_section == SettingsSection::CloudLocations, |root| {
            root.document_child(cloud_locations)
        })
        .when(active_section == SettingsSection::Connections, |root| {
            root.document_child(connections)
        })
        .when(active_section == SettingsSection::Developer, |root| {
            root.document_child(settings_page_header(
                locale.original_text(T::SettingsTabsDeveloper),
                Some(locale.original_text(T::DeveloperTabDescription).into()),
            ))
            .document_child(developer_flags)
            .document_child(local_runtime)
        })
        .when(active_section == SettingsSection::Developer, |root| {
            root.document_child(worktrees).document_child(diagnostics).document_child(onboarding)
        })
        .when(active_section == SettingsSection::Notifications, |root| {
            root.document_child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(SETTINGS_SECTION_GAP))
                    .document_child(settings_page_header(
                        locale.original_text(T::NotificationsSettingsTitle),
                        Some(locale.original_text(T::NotificationsSettingsDescription).into()),
                    ))
                    .document_child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .rounded(px(SETTINGS_CARD_RADIUS))
                            .border_1()
                            .border_color(p::card_border_alpha(0.35))
                            .bg(p::card_bg())
                            .overflow_hidden()
                            .document_child(laid("settings.notification:enabled", settings_toggle_row(
                                "notifications-enabled",
                                locale.original_text(T::NotificationsEnabledTitle),
                                locale.original_text(T::NotificationsEnabledDescription),
                                notifications.enabled,
                                notification_loading,
                                false,
                                on_notifications_enabled,
                            )))
                            .document_child(laid("settings.notification:task-complete", settings_toggle_row(
                                "notifications-task-complete",
                                locale.original_text(T::NotificationsOnTaskCompleteTitle),
                                locale.original_text(T::NotificationsOnTaskCompleteDescription),
                                notifications.enabled && notifications.on_task_complete,
                                notification_loading || !notifications.enabled,
                                true,
                                on_task_complete,
                            )))
                            .document_child(laid("settings.notification:input-needed", settings_toggle_row(
                                "notifications-input-needed",
                                locale.original_text(T::NotificationsOnInputNeededTitle),
                                locale.original_text(T::NotificationsOnInputNeededDescription),
                                notifications.enabled && notifications.on_input_needed,
                                notification_loading || !notifications.enabled,
                                true,
                                on_input_needed,
                            ))),
                    )
                    .when_some(notification_error, |section, error| {
                        section.document_child(
                            div()
                                .max_w(px(420.0))
                                .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                .text_color(p::error_text())
                                .document_child(
                                    locale.format(M::SaveNotificationsError, &[("error", &error)]),
                                ),
                        )
                    }),
            )
        })
        .when(active_section == SettingsSection::Appearance, |root| {
            root.document_child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(SETTINGS_SECTION_GAP))
                    .document_child(settings_page_header(
                        locale.original_text(T::AppearanceSettingsTitle),
                        Some(locale.original_text(T::AppearanceSettingsDescription).into()),
                    ))
                    .document_child(
                        div()
                            .w_full()
                            .relative()
                            .flex()
                            .flex_col()
                            .rounded(px(SETTINGS_CARD_RADIUS))
                            .border_1()
                            .border_color(p::card_border_alpha(0.35))
                            .bg(p::card_bg())
                            .document_child(laid("settings.theme-menu", settings_value_row(
                                "appearance-theme",
                                locale.original_text(T::AppearanceThemeTitle),
                                locale.original_text(T::AppearanceThemeDescription),
                                match theme {
                                    ThemeMode::System => {
                                        locale.original_text(T::AppearanceThemeSystem)
                                    }
                                    ThemeMode::Light => {
                                        locale.original_text(T::AppearanceThemeLight)
                                    }
                                    ThemeMode::Dark => {
                                        locale.original_text(T::AppearanceThemeDark)
                                    }
                                },
                                SettingsValueRowState {
                                    expanded: theme_menu_open,
                                    disabled: false,
                                    border_top: false,
                                    control_width: SETTINGS_VALUE_CONTROL_WIDTH,
                                },
                                on_theme_menu_toggle,
                            )))
                            .children(appearance_error)
                            .children(
                                surfaces.render(
                                    "settings-theme",
                                    (theme_menu_open).then_some(()),
                                    POPUP_DURATION,
                                    |()| {
                                        gpui::deferred(laid(format!("{CONTENT}.theme.menu"), settings_dropdown_menu(
                                            "theme-menu",
                                            locale.original_text(T::AppearanceThemeTitle),
                                            SETTINGS_MENU_TOP,
                                            212.0,
                                            vec![
                                                laid("settings.theme:system", settings_menu_row(
                                                    "theme-system".into(),
                                                    locale.original_text(T::AppearanceThemeSystem).into(),
                                                    theme == ThemeMode::System,
                                                    on_system,
                                                )),
                                                laid("settings.theme:light", settings_menu_row(
                                                    "theme-light".into(),
                                                    locale.original_text(T::AppearanceThemeLight).into(),
                                                    theme == ThemeMode::Light,
                                                    on_light,
                                                )),
                                                laid("settings.theme:dark", settings_menu_row(
                                                    "theme-dark".into(),
                                                    locale.original_text(T::AppearanceThemeDark).into(),
                                                    theme == ThemeMode::Dark,
                                                    on_dark,
                                                )),
                                            ],
                                        )
                                        .popup_motion(PopupSide::Bottom))).with_priority(50).into_any_element()
                                    },
                                )
                            ),
                    ),
            )
        })
        .when(active_section == SettingsSection::Editor, |root| {
            root.document_child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(SETTINGS_SECTION_GAP))
                    .document_child(settings_page_header(
                        locale.original_text(T::EditorSettingsTitle),
                        Some(locale.original_text(T::EditorSettingsDescription).into()),
                    ))
                    .document_child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .rounded(px(SETTINGS_CARD_RADIUS))
                            .border_1()
                            .border_color(p::card_border_alpha(0.35))
                            .bg(p::card_bg())
                            .document_child(
                                div()
                                    .w_full()
                                    .relative()
                                    .document_child(laid("settings.editor.font-size:menu", settings_value_row(
                                        "editor-font-size",
                                        locale.original_text(T::EditorFontSizeTitle),
                                        locale.original_text(T::EditorFontSizeDescription),
                                        format!("{}px", config.font_size),
                                        SettingsValueRowState {
                                            expanded: font_size_menu_open,
                                            disabled: editor_loading,
                                            border_top: false,
                                            control_width: SETTINGS_VALUE_CONTROL_WIDTH,
                                        },
                                        on_font_size_menu_toggle,
                                    )))
                                    .children(
                                        surfaces.render(
                                            "settings-font-size",
                                            (font_size_menu_open).then_some(()),
                                            POPUP_DURATION,
                                            |()| {
                                                let rows = [12, 13, 14, 15, 16, 18, 20, 22, 24, 28, 32]
                                                    .into_iter()
                                                    .map(|size| {
                                                        let on_font_size = Rc::clone(&on_font_size);
                                                        laid(format!("settings.editor.font-size:{size}"), settings_menu_row(
                                                            format!("editor-font-size-{size}").into(),
                                                            format!("{size}px").into(),
                                                            config.font_size == size,
                                                            move |event, window, cx| on_font_size(size, event, window, cx),
                                                        ))
                                                    })
                                                    .collect();
                                                gpui::deferred(laid(format!("{CONTENT}.font-size.menu"), settings_dropdown_menu(
                                                    "editor-font-size-menu",
                                                    locale.original_text(T::EditorFontSizeTitle),
                                                    SETTINGS_MENU_TOP,
                                                    124.0,
                                                    rows,
                                                )
                                                .popup_motion(PopupSide::Bottom))).with_priority(50).into_any_element()
                                            },
                                        )
                                    ),
                            )
                            .document_child(
                                div()
                                    .w_full()
                                    .relative()
                                    .document_child(laid("settings.editor.line-height:menu", settings_value_row(
                                        "editor-line-height",
                                        locale.original_text(T::EditorLineHeightTitle),
                                        locale.original_text(T::EditorLineHeightDescription),
                                        format!("{:.1}", config.line_height),
                                        SettingsValueRowState {
                                            expanded: line_height_menu_open,
                                            disabled: editor_loading,
                                            border_top: true,
                                            control_width: SETTINGS_VALUE_CONTROL_WIDTH,
                                        },
                                        on_line_height_menu_toggle,
                                    )))
                                    .children(
                                        surfaces.render(
                                            "settings-line-height",
                                            (line_height_menu_open).then_some(()),
                                            POPUP_DURATION,
                                            |()| {
                                                let rows = [1.0_f32, 1.2, 1.4, 1.5, 1.6, 1.8, 2.0, 2.2, 2.5]
                                                    .into_iter()
                                                    .map(|line_height| {
                                                        let on_line_height = Rc::clone(&on_line_height);
                                                        laid(format!("settings.editor.line-height:{line_height:.1}"), settings_menu_row(
                                                            format!("editor-line-height-{line_height:.1}").into(),
                                                            format!("{line_height:.1}").into(),
                                                            (config.line_height - line_height).abs() < f32::EPSILON,
                                                            move |event, window, cx| on_line_height(line_height, event, window, cx),
                                                        ))
                                                    })
                                                    .collect();
                                                gpui::deferred(laid(format!("{CONTENT}.line-height.menu"), settings_dropdown_menu(
                                                    "editor-line-height-menu",
                                                    locale.original_text(T::EditorLineHeightTitle),
                                                    SETTINGS_MENU_TOP,
                                                    124.0,
                                                    rows,
                                                )
                                                .popup_motion(PopupSide::Bottom))).with_priority(50).into_any_element()
                                            },
                                        )
                                    ),
                            ),
                    )
                    .when_some(editor_error, |section, error| {
                        section.document_child(
                            div()
                                .max_w(px(420.0))
                                .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                .text_color(p::error_text())
                                .document_child(format!("{}: {error}", locale.original_text(if matches!(editor_config, EditorConfigState::Failed { saving: true, .. }) { T::EditorSaveError } else { T::EditorLoadError }))),
                        )
                    }),
            )
        });

    div()
        .id("settings-root")
        .child(measurement)
        .when(narrow, |root| root.flex_col())
        .on_key_down(move |event, window, cx| {
            if menu_open.is_some() && !event.keystroke.modifiers.modified() {
                match event.keystroke.key.as_str() {
                    "down" => {
                        window.focus_next(cx);
                        cx.stop_propagation();
                    }
                    "up" => {
                        window.focus_prev(cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }
        })
        .size_full()
        .relative()
        .flex()
        .overflow_hidden()
        .font(p::workspace_font())
        .text_size(px(SETTINGS_ROW_TITLE_SIZE))
        .text_color(p::text())
        .document_child(
            div()
                .id("settings-navigation-scroll")
                .overflow_y_scroll()
                .when(!narrow, |rail| rail.w(px(212.0)).h_full())
                .when(narrow, |rail| rail.w_full().h(px(52.0)).overflow_x_scroll())
                .flex_none()
                .flex()
                .when(!narrow, |rail| rail.flex_col())
                .gap(px(2.0))
                .border_r_1()
                .border_color(p::card_border_alpha(0.6))
                .bg(p::card_bg())
                .p(px(if narrow { 8.0 } else { 10.0 }))
                .children({
                    let mut callbacks = std::collections::HashMap::from([
                        (SettingsSection::General, on_general),
                        (SettingsSection::Appearance, on_appearance),
                        (SettingsSection::Workspace, on_workspace),
                        (SettingsSection::Editor, on_editor),
                        (SettingsSection::Notifications, on_notifications),
                        (SettingsSection::Mobile, on_mobile),
                        (SettingsSection::Mcp, on_mcp),
                        (SettingsSection::Agents, on_agents),
                        (SettingsSection::CloudLocations, on_cloud_locations),
                        (SettingsSection::Connections, on_connections),
                        (SettingsSection::Plugins, on_plugins),
                        (SettingsSection::Developer, on_developer),
                    ]);
                    SettingsSection::ALL
                        .into_iter()
                        .map(|(section, control, _)| {
                            laid(
                                format!("settings.section:{control}"),
                                settings_nav_row(
                                    gpui::SharedString::from(format!("settings-nav-{control}")),
                                    section.label(locale),
                                    active_section == section,
                                    callbacks
                                        .remove(&section)
                                        .expect("registered pane callback"),
                                ),
                            )
                        })
                        .collect::<Vec<_>>()
                }),
        )
        .document_child(div().min_w_0().flex_1().document_child(content))
        .when(menu_open.is_some(), |root| root.on_click(on_menu_dismiss))
        .children(plugin_dialog)
        .into_any_element()
}

/// `element`, whose laid-out bounds place the accessibility node of
/// `name` (its control, or a node key).
fn laid(name: impl Into<String>, element: impl IntoElement) -> AnyElement {
    crate::shell::laid_out(vec![name.into()], element)
}

/// The node keys of the Settings dialog's content.
const CONTENT: &str = "overlay.settings.content";

fn settings_dropdown_menu(
    id: &'static str,
    heading: &'static str,
    top: f32,
    width: f32,
    rows: Vec<AnyElement>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .absolute()
        .right(px(SETTINGS_ROW_PADDING_X))
        .top(px(top))
        .w(px(width))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .p(px(4.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(p::card_border_alpha(0.5))
        .bg(p::card_bg())
        .shadow_lg()
        .on_click(|_event, _window, cx| cx.stop_propagation())
        .document_child(
            div()
                .px(px(8.0))
                .py(px(4.0))
                .text_size(px(SETTINGS_META_SIZE))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(p::muted())
                .document_child(heading),
        )
        .document_child(div().mx(px(4.0)).h(px(1.0)).bg(p::card_border_alpha(0.6)))
        .children(rows)
}

fn settings_menu_row(
    id: gpui::SharedString,
    label: gpui::SharedString,
    selected: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .focusable()
        .tab_stop(true)
        .focus_visible(p::focus_ring_style)
        .h(px(28.0))
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .px(px(8.0))
        .rounded(px(5.0))
        .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
        .text_color(p::text())
        .cursor_pointer()
        .hover(|style| style.bg(p::hover()))
        .active(|style| style.bg(p::pressed()))
        .on_click(on_click)
        .document_child(label)
        .when(selected, |row| {
            row.document_child(icon("check", 13.0, p::text()))
        })
        .into_any_element()
}

fn settings_nav_row(
    id: gpui::SharedString,
    label: &'static str,
    selected: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .focusable()
        .tab_stop(true)
        .focus_visible(p::focus_ring_style)
        .flex_none()
        .min_h(px(30.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .when(selected, |row| {
            row.bg(p::canvas()).font_weight(gpui::FontWeight::MEDIUM)
        })
        .text_size(px(SETTINGS_ROW_TITLE_SIZE))
        .line_height(px(20.0))
        .text_color(if selected { p::text() } else { p::tree_text() })
        .cursor_pointer()
        .hover(|style| style.bg(p::canvas()))
        .on_click(on_click)
        .document_child(label)
        .into_any_element()
}

pub(crate) fn settings_toggle_row(
    id: &'static str,
    title: &'static str,
    description: &'static str,
    checked: bool,
    disabled: bool,
    border_top: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .w_full()
        .px(px(SETTINGS_ROW_PADDING_X))
        .py(px(SETTINGS_ROW_PADDING_Y))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(20.0))
        .when(border_top, |row| {
            row.border_t_1().border_color(p::card_border_alpha(0.3))
        })
        .document_child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .document_child(
                    div()
                        .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                        .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p::text())
                        .document_child(title),
                )
                .document_child(
                    div()
                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                        .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                        .text_color(p::muted())
                        .document_child(description),
                ),
        )
        .document_child(switch(id, checked, disabled, on_click))
        .into_any_element()
}

/// The one on/off control used everywhere in settings: a 36x20 track that
/// carries the primary fill when on and the input fill when off, with a 16px
/// knob inset by 2px on the surface color.
pub(crate) fn switch(
    id: impl Into<gpui::ElementId>,
    checked: bool,
    disabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let id = id.into();
    let thumb_id = gpui::SharedString::from(format!("switch-thumb-{id:?}"));
    div()
        .id(id)
        .focusable()
        .tab_stop(true)
        .focus_visible(p::focus_ring_style)
        .w(px(36.0))
        .h(px(20.0))
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(10.0))
        .px(px(2.0))
        .bg(if checked { p::blue() } else { p::input() })
        .when(disabled, |control| {
            control
                .opacity(0.5)
                .cursor(gpui::CursorStyle::OperationNotAllowed)
        })
        .when(!disabled, |control| {
            control
                .cursor_pointer()
                .hover(|style| style.opacity(0.86))
                .active(|style| style.opacity(0.7))
                .on_click(on_click)
        })
        .document_child(
            div()
                .size(px(16.0))
                .rounded(px(8.0))
                .bg(p::control_knob())
                .tween(
                    thumb_id,
                    if checked { 16.0 } else { 0.0 },
                    |thumb, offset| thumb.ml(px(offset)),
                ),
        )
        .into_any_element()
}

#[derive(Clone, Copy)]
pub(crate) struct SettingsValueRowState {
    pub(crate) expanded: bool,
    pub(crate) disabled: bool,
    pub(crate) border_top: bool,
    /// The control's width; wide enough for the longest choice.
    pub(crate) control_width: f32,
}

/// The value control's width when its choices are short (`14px`, `1.6`).
pub(crate) const SETTINGS_VALUE_CONTROL_WIDTH: f32 = 172.0;

pub(crate) fn settings_value_row(
    id: &'static str,
    title: &'static str,
    description: &'static str,
    value: impl Into<gpui::SharedString>,
    state: SettingsValueRowState,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .w_full()
        .px(px(SETTINGS_ROW_PADDING_X))
        .py(px(SETTINGS_ROW_PADDING_Y))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(20.0))
        .when(state.border_top, |row| {
            row.border_t_1().border_color(p::card_border_alpha(0.3))
        })
        .when(state.disabled, |row| row.opacity(0.55))
        .document_child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .document_child(
                    div()
                        .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                        .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p::text())
                        .document_child(title),
                )
                .document_child(
                    div()
                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                        .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                        .text_color(p::muted())
                        .document_child(description),
                ),
        )
        .document_child(
            div()
                .id(id)
                .focusable()
                .tab_stop(true)
                .focus_visible(p::focus_ring_style)
                .w(px(state.control_width))
                .h(px(SETTINGS_CONTROL_HEIGHT))
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .px(px(10.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(p::card_border_alpha(0.4))
                .bg(p::canvas())
                .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
                .text_color(p::text())
                .when(!state.disabled, |button| {
                    button
                        .cursor_pointer()
                        .hover(|style| style.border_color(p::muted()).bg(p::hover()))
                        .active(|style| style.bg(p::pressed()))
                        .on_click(on_click)
                })
                .document_child(div().min_w_0().truncate().document_child(value.into()))
                .document_child(icon(
                    if state.expanded {
                        "chevron-up"
                    } else {
                        "chevron-down"
                    },
                    13.0,
                    p::muted(),
                )),
        )
        .into_any_element()
}

#[cfg(test)]
mod pane_registry_tests {
    use super::*;
    #[test]
    fn every_settings_entry_has_one_route_and_bilingual_label() {
        let mut controls = std::collections::HashSet::new();
        for (section, control, _) in SettingsSection::ALL {
            assert!(controls.insert(control));
            assert_eq!(SettingsSection::from_control(control), Some(section));
            for locale in [Locale::En, Locale::Ja] {
                assert!(!section.label(locale).is_empty());
            }
        }
        assert_eq!(SettingsSection::Mobile.label(Locale::En), "Mobile");
        assert_eq!(SettingsSection::Connections.label(Locale::Ja), "接続");
        assert_eq!(
            SettingsSection::CloudLocations.label(Locale::En),
            "Cloud & locations"
        );
        assert_eq!(SettingsSection::CloudLocations.key(), "cloud-locations");
        let order = SettingsSection::ALL.map(|(section, _, _)| section);
        let agents = order
            .iter()
            .position(|section| *section == SettingsSection::Agents)
            .unwrap();
        assert_eq!(order[agents + 1], SettingsSection::CloudLocations);
        assert_eq!(order[agents + 2], SettingsSection::Connections);
        assert_eq!(order[agents + 3], SettingsSection::Plugins);
        assert_eq!(SettingsSection::Plugins.label(Locale::En), "Plugins");
        assert_eq!(order[agents + 4], SettingsSection::Developer);
        let labels = SettingsSection::ALL.map(|(section, _, _)| section.label(Locale::Ja));
        assert_eq!(
            labels,
            [
                "一般",
                "外観",
                "ワークスペース",
                "エディタ",
                "通知",
                "モバイル",
                "MCP",
                "エージェント",
                "Cloud・接続先",
                "接続",
                "プラグイン",
                "開発用"
            ]
        );
        // Links from before the split open Developer.
        assert_eq!(
            SettingsSection::from_control("backend"),
            Some(SettingsSection::Developer)
        );
        assert_eq!(SettingsSection::from_control("unknown"), None);
    }
}
