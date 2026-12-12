//! The workspace commands a window handles, as typed GPUI actions: menu
//! items and key equivalents follow one route to the active window.

use gpui::actions;

actions!(
    chro_native_menu,
    [
        CloseActiveTab,
        NextTab,
        PreviousTab,
        CloseWindow,
        ToggleFullscreen,
        TogglePaneMaximize,
        MinimizeWindow,
        ZoomWindow,
        ZoomIn,
        ZoomOut,
        ResetZoom,
    ]
);

/// The window actions `chro desktop action` runs, by the name the command
/// line uses. Each is dispatched as the registered GPUI action, so it does
/// exactly what its menu item or shortcut does. App-wide actions that end or
/// hide the app (quit, hide) are deliberately not listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewAction {
    CloseTab,
    NextTab,
    PreviousTab,
    TogglePaneMaximize,
    CloseWindow,
    ToggleFullscreen,
    MinimizeWindow,
    ZoomWindow,
    ZoomIn,
    ZoomOut,
    ResetZoom,
    SwitchToEdge,
}

impl ViewAction {
    /// (action, command line name, registered GPUI action name)
    pub const ALL: [(Self, &'static str, &'static str); 12] = [
        (
            Self::CloseTab,
            "close-tab",
            "chro_native_menu::CloseActiveTab",
        ),
        (Self::NextTab, "next-tab", "chro_native_menu::NextTab"),
        (
            Self::PreviousTab,
            "previous-tab",
            "chro_native_menu::PreviousTab",
        ),
        (
            Self::TogglePaneMaximize,
            "toggle-pane-maximize",
            "chro_native_menu::TogglePaneMaximize",
        ),
        (
            Self::CloseWindow,
            "close-window",
            "chro_native_menu::CloseWindow",
        ),
        (
            Self::ToggleFullscreen,
            "toggle-fullscreen",
            "chro_native_menu::ToggleFullscreen",
        ),
        (
            Self::MinimizeWindow,
            "minimize-window",
            "chro_native_menu::MinimizeWindow",
        ),
        (
            Self::ZoomWindow,
            "zoom-window",
            "chro_native_menu::ZoomWindow",
        ),
        (Self::ZoomIn, "zoom-in", "chro_native_menu::ZoomIn"),
        (Self::ZoomOut, "zoom-out", "chro_native_menu::ZoomOut"),
        (Self::ResetZoom, "reset-zoom", "chro_native_menu::ResetZoom"),
        // Registered by the desktop app, which owns the edge window.
        (
            Self::SwitchToEdge,
            "switch-to-edge",
            "chro_native_menu::SwitchToEdge",
        ),
    ];

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .find(|(_, cli, _)| *cli == name)
            .map(|(action, _, _)| *action)
    }

    pub fn names() -> impl Iterator<Item = &'static str> {
        Self::ALL.iter().map(|(_, cli, _)| *cli)
    }

    pub fn gpui_name(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(action, _, _)| *action == self)
            .map(|(_, _, gpui)| *gpui)
            .expect("every view action is listed")
    }
}

#[cfg(test)]
mod tests {
    use gpui::Action;

    use super::*;

    #[test]
    fn view_actions_name_the_actions_this_module_registers() {
        let own: [(ViewAction, &dyn Action); 11] = [
            (ViewAction::CloseTab, &CloseActiveTab),
            (ViewAction::NextTab, &NextTab),
            (ViewAction::PreviousTab, &PreviousTab),
            (ViewAction::TogglePaneMaximize, &TogglePaneMaximize),
            (ViewAction::CloseWindow, &CloseWindow),
            (ViewAction::ToggleFullscreen, &ToggleFullscreen),
            (ViewAction::MinimizeWindow, &MinimizeWindow),
            (ViewAction::ZoomWindow, &ZoomWindow),
            (ViewAction::ZoomIn, &ZoomIn),
            (ViewAction::ZoomOut, &ZoomOut),
            (ViewAction::ResetZoom, &ResetZoom),
        ];
        for (view, action) in own {
            assert_eq!(view.gpui_name(), action.name());
        }
        for (action, name, _) in ViewAction::ALL {
            assert_eq!(ViewAction::from_name(name), Some(action));
        }
        assert_eq!(ViewAction::from_name("zoom-in"), Some(ViewAction::ZoomIn));
        assert_eq!(ViewAction::from_name("zoom-out"), Some(ViewAction::ZoomOut));
        assert_eq!(
            ViewAction::from_name("reset-zoom"),
            Some(ViewAction::ResetZoom)
        );
        assert_eq!(ViewAction::from_name("quit"), None);
    }
}
