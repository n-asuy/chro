//! The backend settings a window shows and applies: appearance, editor,
//! preferences and notifications, each with its load and save state. The
//! store is an entity: it applies what a feed changed and publishes it as a
//! [`SettingsChanges`], which the views that show settings subscribe to.

use gpui::Context;
use ui_core::i18n::Locale;

use crate::services::{
    AppearanceConfigState, EditorConfigState, NotificationConfigState, PreferencesState,
    SettingsFeedDelta,
};

pub(in crate::shell) struct SettingsStore {
    appearance: AppearanceConfigState,
    editor: EditorConfigState,
    preferences: PreferencesState,
    notifications: NotificationConfigState,
}

impl Default for SettingsStore {
    fn default() -> Self {
        Self {
            appearance: AppearanceConfigState::NotLoaded,
            editor: EditorConfigState::NotLoaded,
            preferences: PreferencesState::NotLoaded,
            notifications: NotificationConfigState::NotLoaded,
        }
    }
}

/// What a settings change touched. A state can move (loading, saving,
/// failed) while the configuration it holds stays; the configuration flags
/// say when the configuration itself changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::shell) struct SettingsChanges {
    /// A setting's load or save state moved, its configuration or not.
    pub(in crate::shell) states: bool,
    /// The appearance configuration changed.
    pub(in crate::shell) appearance: bool,
    /// The editor configuration changed.
    pub(in crate::shell) editor: bool,
    /// The interface language changed.
    pub(in crate::shell) locale: bool,
    /// Whether file trees list hidden entries changed.
    pub(in crate::shell) show_hidden_entries: bool,
    /// The notification state moved.
    pub(in crate::shell) notifications: bool,
}

impl gpui::EventEmitter<SettingsChanges> for SettingsStore {}

impl SettingsStore {
    pub(in crate::shell) fn appearance(&self) -> &AppearanceConfigState {
        &self.appearance
    }

    pub(in crate::shell) fn editor(&self) -> &EditorConfigState {
        &self.editor
    }

    pub(in crate::shell) fn preferences(&self) -> &PreferencesState {
        &self.preferences
    }

    pub(in crate::shell) fn notifications(&self) -> &NotificationConfigState {
        &self.notifications
    }

    /// The language the interface is drawn in: the preferred one, English
    /// until the preferences load.
    pub(in crate::shell) fn locale(&self) -> Locale {
        match self.preferences.current().map(|value| value.language) {
            Some(backend_protocol::LanguagePreference::Ja) => Locale::Ja,
            Some(backend_protocol::LanguagePreference::En) | None => Locale::En,
        }
    }

    /// Takes the settings states a feed carried, publishes what they
    /// changed, and returns it.
    pub(in crate::shell) fn apply_feed(
        &mut self,
        delta: SettingsFeedDelta,
        cx: &mut Context<Self>,
    ) -> SettingsChanges {
        let changes = self.apply_delta(delta);
        if changes.states {
            cx.emit(changes.clone());
        }
        changes
    }

    fn apply_delta(&mut self, delta: SettingsFeedDelta) -> SettingsChanges {
        let mut changes = SettingsChanges::default();
        if let Some(appearance) = delta.appearance_config {
            changes.appearance = appearance.current() != self.appearance.current();
            changes.states |= appearance != self.appearance;
            self.appearance = appearance;
        }
        if let Some(editor) = delta.editor_config {
            changes.editor = editor.current() != self.editor.current();
            changes.states |= editor != self.editor;
            self.editor = editor;
        }
        if let Some(preferences) = delta.preferences {
            let hidden = |state: &PreferencesState| state.current().map(|p| p.show_hidden_entries);
            changes.show_hidden_entries = hidden(&preferences) != hidden(&self.preferences);
            let locale = self.locale();
            changes.states |= preferences != self.preferences;
            self.preferences = preferences;
            changes.locale = self.locale() != locale;
        }
        if let Some(notifications) = delta.notification_config {
            changes.notifications = notifications != self.notifications;
            changes.states |= changes.notifications;
            self.notifications = notifications;
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use backend_protocol::{
        AppTheme, AppearanceConfig, EditorConfig, LanguagePreference, NotificationConfig,
        PreferencesPayload,
    };
    use gpui::AppContext as _;

    use super::*;

    fn store(
        cx: &mut gpui::TestAppContext,
    ) -> (
        gpui::Entity<SettingsStore>,
        Rc<RefCell<Vec<SettingsChanges>>>,
    ) {
        let store = cx.new(|_| SettingsStore::default());
        let published = Rc::new(RefCell::new(Vec::new()));
        let seen = published.clone();
        cx.update(|cx| {
            cx.subscribe(&store, move |_, changes: &SettingsChanges, _| {
                seen.borrow_mut().push(changes.clone());
            })
            .detach();
        });
        (store, published)
    }

    fn preferences(language: LanguagePreference, show_hidden_entries: bool) -> PreferencesState {
        PreferencesState::Ready(PreferencesPayload {
            language,
            show_hidden_entries,
        })
    }

    fn appearance(theme: AppTheme) -> AppearanceConfig {
        AppearanceConfig {
            retained: Default::default(),
            theme,
        }
    }

    #[gpui::test]
    fn the_language_and_hidden_entries_follow_the_preferences(cx: &mut gpui::TestAppContext) {
        let (store, published) = store(cx);
        store.read_with(cx, |store, _| assert_eq!(store.locale(), Locale::En));
        let changes = store.update(cx, |store, cx| {
            store.apply_feed(
                SettingsFeedDelta {
                    preferences: Some(preferences(LanguagePreference::Ja, true)),
                    ..SettingsFeedDelta::default()
                },
                cx,
            )
        });
        assert_eq!(
            changes,
            SettingsChanges {
                states: true,
                locale: true,
                show_hidden_entries: true,
                ..SettingsChanges::default()
            }
        );
        store.read_with(cx, |store, _| assert_eq!(store.locale(), Locale::Ja));

        // Saving the same preferences moves the state, not the language.
        let saving = PreferencesState::Loading(Some(PreferencesPayload {
            language: LanguagePreference::Ja,
            show_hidden_entries: true,
        }));
        let changes = store.update(cx, |store, cx| {
            store.apply_feed(
                SettingsFeedDelta {
                    preferences: Some(saving),
                    ..SettingsFeedDelta::default()
                },
                cx,
            )
        });
        assert_eq!(
            changes,
            SettingsChanges {
                states: true,
                ..SettingsChanges::default()
            }
        );
        assert_eq!(published.borrow().len(), 2);
    }

    #[gpui::test]
    fn a_configuration_change_is_told_apart_from_a_state_move(cx: &mut gpui::TestAppContext) {
        let (store, published) = store(cx);
        let changes = store.update(cx, |store, cx| {
            store.apply_feed(
                SettingsFeedDelta {
                    appearance_config: Some(AppearanceConfigState::Ready(appearance(
                        AppTheme::Dark,
                    ))),
                    editor_config: Some(EditorConfigState::Loading(None)),
                    ..SettingsFeedDelta::default()
                },
                cx,
            )
        });
        assert_eq!(
            changes,
            SettingsChanges {
                states: true,
                appearance: true,
                ..SettingsChanges::default()
            },
            "a loading editor state holds no configuration yet"
        );
        let changes = store.update(cx, |store, cx| {
            store.apply_feed(
                SettingsFeedDelta {
                    appearance_config: Some(AppearanceConfigState::Loading(Some(appearance(
                        AppTheme::Dark,
                    )))),
                    editor_config: Some(EditorConfigState::Ready(EditorConfig::default())),
                    ..SettingsFeedDelta::default()
                },
                cx,
            )
        });
        assert_eq!(
            changes,
            SettingsChanges {
                states: true,
                editor: true,
                ..SettingsChanges::default()
            }
        );
        store.read_with(cx, |store, _| {
            assert_eq!(
                store.appearance().current().map(|config| config.theme),
                Some(AppTheme::Dark)
            );
            assert_eq!(store.editor().current(), Some(&EditorConfig::default()));
        });
        assert_eq!(published.borrow().len(), 2);
    }

    #[gpui::test]
    fn an_unchanged_state_publishes_nothing(cx: &mut gpui::TestAppContext) {
        let (store, published) = store(cx);
        let notifications = NotificationConfigState::Ready(NotificationConfig::default());
        let delta = SettingsFeedDelta {
            notification_config: Some(notifications.clone()),
            ..SettingsFeedDelta::default()
        };
        let changes = store.update(cx, |store, cx| store.apply_feed(delta.clone(), cx));
        assert!(changes.notifications && changes.states);
        let changes = store.update(cx, |store, cx| store.apply_feed(delta, cx));
        assert_eq!(changes, SettingsChanges::default());
        let changes = store.update(cx, |store, cx| {
            store.apply_feed(SettingsFeedDelta::default(), cx)
        });
        assert_eq!(changes, SettingsChanges::default());
        assert_eq!(published.borrow().len(), 1);
        store.read_with(cx, |store, _| {
            assert_eq!(store.notifications(), &notifications)
        });
    }
}
