//! Settings › 一般 › バックグラウンドと起動: whether the app keeps a menu bar
//! icon, starts at login, holds off sleep while sessions run, and what ⌘Q
//! does while they run.

use super::resident::{action_error_line, resident_control};
use super::*;
use crate::backend_control::{QuitBehavior, RunLocation};
use crate::settings_view::{settings_toggle_row, settings_value_row, SettingsValueRowState};

/// Wide enough for the longest choice in either language.
const CHOICE_WIDTH: f32 = 232.0;

const SHOW_IN_MENU_BAR: &str = "settings.background:show-in-menu-bar";
const START_AT_LOGIN: &str = "settings.background:start-at-login";
const PREVENT_SLEEP: &str = "settings.background:prevent-sleep";
const QUIT_MENU: &str = "settings.background:quit-menu";

/// The control that picks `behavior` in the quit menu.
fn quit_control(behavior: QuitBehavior) -> &'static str {
    match behavior {
        QuitBehavior::AskWhileRunning => "settings.background-quit:ask",
        QuitBehavior::KeepRunning => "settings.background-quit:keep-running",
        QuitBehavior::StopAll => "settings.background-quit:stop-all",
    }
}

pub(in crate::shell) fn quit_behavior_label(behavior: QuitBehavior) -> T {
    match behavior {
        QuitBehavior::AskWhileRunning => T::QuitBehaviorAsk,
        QuitBehavior::KeepRunning => T::QuitBehaviorKeepRunning,
        QuitBehavior::StopAll => T::QuitBehaviorStopAll,
    }
}

/// Only macOS holds off idle sleep for a running session.
fn sleep_offered() -> bool {
    crate::shell::host::platform() == ui_core::host::Platform::Mac
}

impl ChroShell {
    fn quit_behavior_texts(&self) -> (&'static str, &'static str) {
        if crate::shell::host::platform() == ui_core::host::Platform::Mac {
            (
                self.text(T::BackgroundQuitBehavior),
                self.text(T::BackgroundQuitBehaviorDescription),
            )
        } else {
            (
                self.text(T::BackgroundQuitBehaviorOther),
                self.text(T::BackgroundQuitBehaviorOtherDescription),
            )
        }
    }

    /// The background controls; `false` when `control` is not one.
    pub(super) fn handle_background_control(
        &mut self,
        control: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        match control {
            SHOW_IN_MENU_BAR => self.save_resident_preferences(
                |preferences| preferences.show_in_menu_bar = !preferences.show_in_menu_bar,
                cx,
            ),
            START_AT_LOGIN => self.save_resident_preferences(
                |preferences| preferences.start_at_login = !preferences.start_at_login,
                cx,
            ),
            PREVENT_SLEEP => self.save_resident_preferences(
                |preferences| preferences.prevent_sleep = !preferences.prevent_sleep,
                cx,
            ),
            QUIT_MENU => {
                self.toggle_settings_menu(crate::settings_view::SettingsMenu::QuitBehavior, cx)
            }
            _ => {
                let Some(behavior) = QuitBehavior::ALL
                    .into_iter()
                    .find(|behavior| quit_control(*behavior) == control)
                else {
                    return false;
                };
                self.settings_state.settings_menu_open = None;
                self.save_resident_preferences(
                    |preferences| preferences.quit_behavior = behavior,
                    cx,
                );
            }
        }
        true
    }

    pub(in crate::shell) fn background_settings_content(
        &self,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let preferences = &self.resident.preferences;
        let busy = self.resident.busy;
        let menu_open = self.settings_state.settings_menu_open
            == Some(crate::settings_view::SettingsMenu::QuitBehavior);
        let (quit_title, quit_description) = self.quit_behavior_texts();
        // Starting at login brings up this computer's runtime; a remote host
        // runs on its own.
        let login_offered = preferences.location == RunLocation::ThisMac;
        let quit_row = div()
            .w_full()
            .relative()
            .child(self.laid_out_for(
                vec![QUIT_MENU.into()],
                settings_value_row(
                    "background-quit-behavior",
                    quit_title,
                    quit_description,
                    self.text(quit_behavior_label(preferences.quit_behavior)),
                    SettingsValueRowState {
                        expanded: menu_open,
                        disabled: false,
                        border_top: true,
                        control_width: CHOICE_WIDTH,
                    },
                    cx.surface_listener(|shell, event: &ClickEvent, window, cx| {
                        if event.standard_click() {
                            cx.stop_propagation();
                            shell.handle_resident_backend_control(QUIT_MENU, window, cx);
                        }
                    }),
                ),
            ))
            .children(self.surfaces.render(
                "settings-quit-behavior",
                menu_open.then_some(()),
                POPUP_DURATION,
                |()| {
                    let rows = QuitBehavior::ALL
                        .into_iter()
                        .map(|behavior| {
                            let control = quit_control(behavior);
                            self.laid_out_for(
                                vec![control.into()],
                                settings_agent_select_row(
                                    control,
                                    self.text(quit_behavior_label(behavior)),
                                    preferences.quit_behavior == behavior,
                                    resident_control!(cx, control),
                                ),
                            )
                        })
                        .collect();
                    gpui::deferred(
                        settings_agent_select_menu("background-quit-menu", quit_title, rows)
                            .popup_motion(PopupSide::Bottom),
                    )
                    .with_priority(50)
                    .into_any_element()
                },
            ));
        settings_section(self.text(T::SettingsBackgroundTitle), None)
            .child(
                settings_card()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(self.laid_out_for(
                        vec![SHOW_IN_MENU_BAR.into()],
                        settings_toggle_row(
                            "background-show-in-menu-bar",
                            self.text(T::BackgroundShowInMenuBar),
                            self.text(T::BackgroundShowInMenuBarDescription),
                            preferences.show_in_menu_bar,
                            busy,
                            false,
                            resident_control!(cx, SHOW_IN_MENU_BAR),
                        ),
                    ))
                    .child(self.laid_out_for(
                        vec![START_AT_LOGIN.into()],
                        settings_toggle_row(
                            "background-start-at-login",
                            self.text(T::BackgroundStartAtLogin),
                            self.text(T::BackgroundStartAtLoginDescription),
                            login_offered && preferences.start_at_login,
                            busy || !login_offered,
                            true,
                            resident_control!(cx, START_AT_LOGIN),
                        ),
                    ))
                    .when(sleep_offered(), |card| {
                        card.child(self.laid_out_for(
                            vec![PREVENT_SLEEP.into()],
                            settings_toggle_row(
                                "background-prevent-sleep",
                                self.text(T::BackgroundPreventSleep),
                                self.text(T::BackgroundPreventSleepDescription),
                                preferences.prevent_sleep,
                                busy,
                                true,
                                resident_control!(cx, PREVENT_SLEEP),
                            ),
                        ))
                    })
                    .child(quit_row),
            )
            .children(self.resident.action_error.clone().map(action_error_line))
            .into_any_element()
    }

    pub(in crate::shell) fn append_background_settings_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        bounds: crate::accessibility::LogicalRect,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::{Action, Role};

        let preferences = &self.resident.preferences;
        let busy = self.resident.busy;
        let row =
            |index: f64| LogicalRect::new(bounds.x, bounds.y + index * 64.0, bounds.width, 60.0);
        let mut index = 0.0;
        let login_offered = preferences.location == RunLocation::ThisMac;
        let mut toggles = vec![
            (
                "show-in-menu-bar",
                T::BackgroundShowInMenuBar,
                SHOW_IN_MENU_BAR,
                preferences.show_in_menu_bar,
                busy,
            ),
            (
                "start-at-login",
                T::BackgroundStartAtLogin,
                START_AT_LOGIN,
                login_offered && preferences.start_at_login,
                busy || !login_offered,
            ),
        ];
        if sleep_offered() {
            toggles.push((
                "prevent-sleep",
                T::BackgroundPreventSleep,
                PREVENT_SLEEP,
                preferences.prevent_sleep,
                busy,
            ));
        }
        for (suffix, label, control, checked, disabled) in toggles {
            tree.add_toggle(
                parent,
                format!("{key}.background.{suffix}"),
                self.text(label),
                row(index),
                control,
                checked,
                disabled,
            );
            index += 1.0;
        }
        let (quit_title, _) = self.quit_behavior_texts();
        let menu_open = self.settings_state.settings_menu_open
            == Some(crate::settings_view::SettingsMenu::QuitBehavior);
        let quit = row(index);
        tree.add(
            parent,
            format!("{key}.background.quit-behavior"),
            Role::ComboBox,
            quit_title,
            Some(
                self.text(quit_behavior_label(preferences.quit_behavior))
                    .to_owned(),
            ),
            LogicalRect::new(
                quit.x + quit.width - f64::from(CHOICE_WIDTH) - 4.0,
                quit.y + 14.0,
                f64::from(CHOICE_WIDTH),
                32.0,
            ),
            NodeState {
                expanded: Some(menu_open),
                ..NodeState::default()
            },
            &[Action::Click, Action::Focus],
            Some(QUIT_MENU.to_owned()),
        );
        if menu_open {
            let menu = tree.add_container(
                parent,
                format!("{key}.background.quit-behavior.menu"),
                Role::Menu,
                quit_title,
                LogicalRect::new(quit.x + quit.width - 216.0, quit.y + 50.0, 212.0, 120.0),
            );
            for (option, behavior) in QuitBehavior::ALL.into_iter().enumerate() {
                tree.add(
                    menu,
                    format!("{key}.background.quit-behavior.option.{option}"),
                    Role::MenuItem,
                    self.text(quit_behavior_label(behavior)),
                    None,
                    LogicalRect::new(
                        quit.x + quit.width - 212.0,
                        quit.y + 84.0 + option as f64 * 30.0,
                        204.0,
                        28.0,
                    ),
                    NodeState {
                        selected: preferences.quit_behavior == behavior,
                        ..NodeState::default()
                    },
                    &[Action::Click, Action::Focus],
                    Some(quit_control(behavior).to_owned()),
                );
            }
        }
    }
}
