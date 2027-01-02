//! Native application-menu contract from the pinned Tauri shell.
//!
//! On macOS the menu bar receives command-key equivalents before GPUI's root
//! view. In particular, Command-W must close the active tab while
//! Shift-Command-W closes the native window. Keeping those commands as typed
//! GPUI actions also makes menu clicks and key equivalents follow one route.

use gpui::{actions, App, KeyBinding, Menu, MenuItem, SystemMenuType};

use ::shell::pane_zoom::ZoomCommand;
use ::shell::workspace_actions::{
    CloseActiveTab, CloseWindow, MinimizeWindow, NextTab, PreviousTab, ResetZoom, ToggleFullscreen,
    TogglePaneMaximize, ZoomIn, ZoomOut, ZoomWindow,
};

thread_local! { static UI_LOCALE: std::cell::Cell<ui_core::i18n::Locale> = const { std::cell::Cell::new(ui_core::i18n::Locale::En) }; }

pub fn current_locale() -> ui_core::i18n::Locale {
    UI_LOCALE.with(std::cell::Cell::get)
}

actions!(
    chro_native_menu,
    [
        AboutChro,
        HideApplication,
        HideOtherApplications,
        ShowAllApplications,
        QuitApplication,
        QuitWithBackend,
        BringAllWindowsToFront,
        SwitchToEdge,
    ]
);

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("alt-cmd-e", SwitchToEdge, None)]);
    cx.on_action(|_: &SwitchToEdge, cx| cx.defer(crate::windowing::switch_to_edge));
    #[cfg(target_os = "macos")]
    install_native_key_monitor(cx);
    let (next, previous) = if cfg!(target_os = "macos") {
        ("cmd-shift-]", "cmd-shift-[")
    } else {
        ("ctrl-pagedown", "ctrl-pageup")
    };
    cx.bind_keys([
        KeyBinding::new(next, NextTab, None),
        KeyBinding::new(previous, PreviousTab, None),
    ]);
    cx.on_action(|_: &NextTab, cx| select_tab(::shell::tab_shortcuts::TabSelection::Next, cx));
    cx.on_action(|_: &PreviousTab, cx| {
        select_tab(::shell::tab_shortcuts::TabSelection::Previous, cx)
    });

    cx.bind_keys([
        KeyBinding::new("cmd-q", QuitApplication, None),
        KeyBinding::new("alt-cmd-q", QuitWithBackend, None),
        KeyBinding::new("cmd-h", HideApplication, None),
        KeyBinding::new("cmd-alt-h", HideOtherApplications, None),
        KeyBinding::new("cmd-w", CloseActiveTab, None),
        KeyBinding::new("cmd-shift-w", CloseWindow, None),
        KeyBinding::new("ctrl-cmd-f", ToggleFullscreen, None),
        KeyBinding::new("cmd-m", MinimizeWindow, None),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-shift-enter"
            } else {
                "ctrl-shift-enter"
            },
            TogglePaneMaximize,
            None,
        ),
    ]);
    // The first binding of each action is the one its menu item shows.
    // Shift-= types "+" on a US layout and Shift-- types "=" on a JIS
    // layout; GPUI reports the typed character, so both spellings are bound.
    let zoom_keys = if cfg!(target_os = "macos") {
        ["cmd-=", "cmd-+", "cmd--", "cmd-_", "cmd-0"]
    } else {
        ["ctrl-=", "ctrl-+", "ctrl--", "ctrl-_", "ctrl-0"]
    };
    cx.bind_keys([
        KeyBinding::new(zoom_keys[0], ZoomIn, None),
        KeyBinding::new(zoom_keys[1], ZoomIn, None),
        KeyBinding::new(zoom_keys[2], ZoomOut, None),
        KeyBinding::new(zoom_keys[3], ZoomOut, None),
        KeyBinding::new(zoom_keys[4], ResetZoom, None),
    ]);
    cx.on_action(|_: &ZoomIn, cx| zoom_active_window(ZoomCommand::In, cx));
    cx.on_action(|_: &ZoomOut, cx| zoom_active_window(ZoomCommand::Out, cx));
    cx.on_action(|_: &ResetZoom, cx| zoom_active_window(ZoomCommand::Reset, cx));
    cx.on_action(|_: &QuitApplication, cx| crate::windowing::menu_quit(cx));
    cx.on_action(|_: &QuitWithBackend, cx| cx.defer(crate::windowing::quit_with_backend));
    cx.on_action(|_: &AboutChro, _cx| native_application_command(NativeApplicationCommand::About));
    cx.on_action(|_: &HideApplication, _cx| {
        native_application_command(NativeApplicationCommand::Hide)
    });
    cx.on_action(|_: &HideOtherApplications, _cx| {
        native_application_command(NativeApplicationCommand::HideOthers)
    });
    cx.on_action(|_: &ShowAllApplications, _cx| {
        native_application_command(NativeApplicationCommand::ShowAll)
    });
    cx.on_action(|_: &BringAllWindowsToFront, _cx| {
        native_application_command(NativeApplicationCommand::ArrangeWindowsInFront)
    });
    // AppKit validates menu items outside GPUI's focused element dispatch
    // tree. Keep window-scoped commands globally available, then deliver them
    // to the typed active Chro window when no rendered element consumed them.
    cx.on_action(|_: &CloseActiveTab, cx| {
        if let Some(handle) = cx
            .active_window()
            .and_then(|handle| handle.downcast::<::shell::shell::ChroShell>())
        {
            let _ = handle.update(cx, |shell, _window, cx| {
                if shell.is_edge() {
                    shell.close_edge_panel(cx);
                } else {
                    shell.close_active_tab_from_native_menu(cx);
                }
            });
        }
    });
    cx.on_action(|_: &CloseWindow, cx| {
        if let Some(handle) = cx
            .active_window()
            .and_then(|handle| handle.downcast::<::shell::shell::ChroShell>())
        {
            let _ = handle.update(cx, |shell, window, cx| {
                if shell.is_edge() {
                    shell.close_edge_panel(cx);
                } else {
                    crate::windowing::request_native_close(window, cx);
                }
            });
        }
    });
    cx.on_action(|_: &TogglePaneMaximize, cx| {
        if let Some(handle) = cx
            .active_window()
            .and_then(|handle| handle.downcast::<::shell::shell::ChroShell>())
        {
            let _ = handle.update(cx, |shell, _window, cx| shell.toggle_pane_maximized(cx));
        }
    });
    cx.on_action(|_: &ToggleFullscreen, cx| {
        if let Some(handle) = cx
            .active_window()
            .and_then(|handle| handle.downcast::<::shell::shell::ChroShell>())
        {
            let _ = handle.update(cx, |_shell, window, _cx| window.toggle_fullscreen());
        }
    });
    cx.on_action(|_: &MinimizeWindow, cx| {
        if let Some(handle) = cx
            .active_window()
            .and_then(|handle| handle.downcast::<::shell::shell::ChroShell>())
        {
            let _ = handle.update(cx, |_shell, window, _cx| window.minimize_window());
        }
    });
    cx.on_action(|_: &ZoomWindow, cx| {
        if let Some(handle) = cx
            .active_window()
            .and_then(|handle| handle.downcast::<::shell::shell::ChroShell>())
        {
            let _ = handle.update(cx, |_shell, window, _cx| window.zoom_window());
        }
    });
}

/// Zooms the focused content of the active Chro window, for a menu click or
/// shortcut no rendered element consumed.
fn zoom_active_window(command: ZoomCommand, cx: &mut App) {
    if let Some(handle) = cx
        .active_window()
        .and_then(|handle| handle.downcast::<::shell::shell::ChroShell>())
    {
        let _ = handle.update(cx, |shell, _window, cx| shell.apply_pane_zoom(command, cx));
    }
}

fn select_tab(selection: ::shell::tab_shortcuts::TabSelection, cx: &mut App) {
    if let Some(handle) = cx
        .active_window()
        .and_then(|handle| handle.downcast::<::shell::shell::ChroShell>())
    {
        let _ = handle.update(cx, |shell, _window, cx| {
            shell.select_tab_from_shortcut(selection, cx)
        });
    }
}

pub fn menus() -> Vec<Menu> {
    menus_for(false, ui_core::i18n::Locale::En)
}

/// Records the locale the shared UI shows, which the menus follow.
pub fn set_locale(locale: ui_core::i18n::Locale) {
    UI_LOCALE.with(|current| current.set(locale));
}

thread_local! { static CURRENT: std::cell::Cell<Option<(bool, ui_core::i18n::Locale)>> = const { std::cell::Cell::new(None) }; }

pub fn refresh_quit_item(cx: &mut App) {
    let fullscreen = CURRENT.with(|current| current.get().is_some_and(|state| state.0));
    cx.set_menus(menus_for(fullscreen, current_locale()));
}

/// Rebuilds the menu bar for the active window's fullscreen state and the
/// shared UI's locale when either changed.
pub fn sync_window_menu(window: &gpui::Window, cx: &mut App) {
    if !window.is_window_active() {
        return;
    }
    let locale = current_locale();
    let state = (window.is_fullscreen(), locale);
    CURRENT.with(|current| {
        if current.replace(Some(state)) != Some(state) {
            cx.set_menus(menus_for(state.0, locale));
        }
    });
}

fn menus_for(fullscreen: bool, locale: ui_core::i18n::Locale) -> Vec<Menu> {
    use ui_core::i18n::TranslationKey as T;
    let mut view_items = vec![
        MenuItem::action(locale.original_text(T::ViewZoomIn), ZoomIn),
        MenuItem::action(locale.original_text(T::ViewZoomOut), ZoomOut),
        MenuItem::action(locale.original_text(T::ViewActualSize), ResetZoom),
        MenuItem::separator(),
        MenuItem::action(locale.original_text(T::PaneMaximize), TogglePaneMaximize),
    ];
    if crate::host::edge::exists() {
        view_items.push(MenuItem::action(
            locale.original_text(ui_core::i18n::TranslationKey::SwitchToEdge),
            SwitchToEdge,
        ));
    }
    view_items.push(MenuItem::action(
        locale.original_text(if fullscreen {
            ui_core::i18n::TranslationKey::WorkspaceExitFullscreen
        } else {
            ui_core::i18n::TranslationKey::WorkspaceEnterFullscreen
        }),
        ToggleFullscreen,
    ));
    let label = |en: &'static str, ja: &'static str| match locale {
        ui_core::i18n::Locale::Ja => ja,
        ui_core::i18n::Locale::En => en,
    };
    let mut menus = vec![
        Menu {
            name: "Chro".into(),
            disabled: false,
            items: vec![
                MenuItem::action(label("About Chro", "Chro について"), AboutChro),
                MenuItem::separator(),
                MenuItem::os_submenu(label("Services", "サービス"), SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action(label("Hide Chro", "Chro を非表示"), HideApplication),
                MenuItem::action(label("Hide Others", "ほかを非表示"), HideOtherApplications),
                MenuItem::action(label("Show All", "すべてを表示"), ShowAllApplications),
                MenuItem::separator(),
                MenuItem::action(label("Quit Chro", "Chro を終了"), QuitApplication),
            ],
        },
        Menu {
            name: label("Edit", "編集").into(),
            disabled: false,
            items: vec![
                MenuItem::os_action(
                    label("Undo", "取り消す"),
                    ::shell::prompt_input::Undo,
                    gpui::OsAction::Undo,
                ),
                MenuItem::os_action(
                    label("Redo", "やり直す"),
                    ::shell::prompt_input::Redo,
                    gpui::OsAction::Redo,
                ),
                MenuItem::separator(),
                MenuItem::os_action(
                    label("Cut", "カット"),
                    ::shell::prompt_input::Cut,
                    gpui::OsAction::Cut,
                ),
                MenuItem::os_action(
                    label("Copy", "コピー"),
                    ::shell::prompt_input::Copy,
                    gpui::OsAction::Copy,
                ),
                MenuItem::os_action(
                    label("Paste", "ペースト"),
                    ::shell::prompt_input::Paste,
                    gpui::OsAction::Paste,
                ),
                MenuItem::os_action(
                    label("Select All", "すべてを選択"),
                    ::shell::prompt_input::SelectAll,
                    gpui::OsAction::SelectAll,
                ),
            ],
        },
        Menu {
            name: label("View", "表示").into(),
            disabled: false,
            items: view_items,
        },
        Menu {
            name: label("Window", "ウインドウ").into(),
            disabled: false,
            items: vec![
                MenuItem::action(label("Minimize", "しまう"), MinimizeWindow),
                MenuItem::action(label("Zoom", "拡大／縮小"), ZoomWindow),
                MenuItem::separator(),
                MenuItem::action(
                    locale.original_text(ui_core::i18n::TranslationKey::TabsNext),
                    NextTab,
                ),
                MenuItem::action(
                    locale.original_text(ui_core::i18n::TranslationKey::TabsPrevious),
                    PreviousTab,
                ),
                MenuItem::separator(),
                MenuItem::action(label("Close Tab", "タブを閉じる"), CloseActiveTab),
                MenuItem::action(label("Close Window", "ウインドウを閉じる"), CloseWindow),
                MenuItem::separator(),
                MenuItem::action(
                    label("Bring All to Front", "すべてを手前に移動"),
                    BringAllWindowsToFront,
                ),
            ],
        },
    ];
    // ⌥⌘Q, under the same name as in the menu bar and the quit sheet.
    if crate::windowing::running_turns() > 0 {
        menus[0].items.push(MenuItem::action(
            locale.original_text(ui_core::i18n::TranslationKey::BackendQuitStopAll),
            QuitWithBackend,
        ));
    }
    menus
}

#[derive(Clone, Copy)]
enum NativeApplicationCommand {
    About,
    Hide,
    HideOthers,
    ShowAll,
    ArrangeWindowsInFront,
}

#[cfg(target_os = "macos")]
fn native_application_command(command: NativeApplicationCommand) {
    use objc2::runtime::AnyObject;

    // SAFETY: NSApplication is process-global and all action callbacks are
    // dispatched on GPUI's AppKit UI thread. Each selector is a standard
    // parameterless application-menu action whose sender may be nil.
    unsafe {
        let application: *mut AnyObject =
            objc2::msg_send![objc2::class!(NSApplication), sharedApplication];
        if application.is_null() {
            return;
        }
        let sender = std::ptr::null_mut::<AnyObject>();
        match command {
            NativeApplicationCommand::About => {
                let _: () = objc2::msg_send![application, orderFrontStandardAboutPanel: sender];
            }
            NativeApplicationCommand::Hide => {
                let _: () = objc2::msg_send![application, hide: sender];
            }
            NativeApplicationCommand::HideOthers => {
                let _: () = objc2::msg_send![application, hideOtherApplications: sender];
            }
            NativeApplicationCommand::ShowAll => {
                let _: () = objc2::msg_send![application, unhideAllApplications: sender];
            }
            NativeApplicationCommand::ArrangeWindowsInFront => {
                let _: () = objc2::msg_send![application, arrangeInFront: sender];
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn native_application_command(_command: NativeApplicationCommand) {}

/// AppKit local monitors run before menu key equivalents and WKWebView's
/// responder handling. Reserve tab and dictation chords; other events pass through
/// unchanged, including page editing, IME, history, and ordinary Tab traversal.
#[cfg(target_os = "macos")]
fn install_native_key_monitor(cx: &mut gpui::App) {
    use ::shell::tab_shortcuts::{match_shortcut, TabModifiers};
    use block2::RcBlock;
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    use objc2_foundation::NSString;

    struct Monitor(Retained<AnyObject>);
    impl gpui::Global for Monitor {}
    impl Drop for Monitor {
        fn drop(&mut self) {
            // SAFETY: App globals and NSEvent monitor teardown run on the UI thread.
            unsafe {
                let _: () = msg_send![class!(NSEvent), removeMonitor: &*self.0];
            }
        }
    }

    let app = cx.to_async();
    let handler = RcBlock::new(move |event: *mut AnyObject| -> *mut AnyObject {
        // SAFETY: AppKit supplies a live NSEvent to this main-thread callback.
        unsafe {
            if event.is_null() {
                return event;
            }
            let flags: usize = msg_send![event, modifierFlags];
            let code: u16 = msg_send![event, keyCode];
            let characters: Option<Retained<NSString>> =
                msg_send![event, charactersIgnoringModifiers];
            let key = match code {
                48 => "tab".to_owned(),
                123 => "left".to_owned(),
                124 => "right".to_owned(),
                _ => characters.map(|s| s.to_string()).unwrap_or_default(),
            };
            let voice = speech_to_text::SUPPORTED
                && ::shell::dictation_flow::shortcut(
                    &key,
                    flags & (1 << 20) != 0,
                    flags & (1 << 17) != 0,
                    flags & (1 << 18) != 0,
                    flags & (1 << 19) != 0,
                );
            let selection = match_shortcut(
                &key,
                TabModifiers {
                    control: flags & (1 << 18) != 0,
                    command: flags & (1 << 20) != 0,
                    alt: flags & (1 << 19) != 0,
                    shift: flags & (1 << 17) != 0,
                },
                true,
            );
            // WKWebView answers Command-chords itself while it is first
            // responder, and the menu's key equivalent only matches unshifted
            // "=", so every zoom chord is claimed here before either sees it.
            let zoom = ::shell::pane_zoom::zoom_shortcut(
                &key,
                flags & (1 << 20) != 0,
                flags & (1 << 18) != 0,
                flags & (1 << 19) != 0,
            );
            if selection.is_none() && !voice && zoom.is_none() {
                return event;
            }
            let event_window: *mut AnyObject = msg_send![event, window];
            let application: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let key_window: *mut AnyObject = msg_send![application, keyWindow];
            if event_window.is_null() || event_window != key_window {
                return event;
            }
            let handled = app.update(|cx| {
                let Some(handle) = cx
                    .active_window()
                    .and_then(|handle| handle.downcast::<::shell::shell::ChroShell>())
                else {
                    return false;
                };
                handle
                    .update(cx, |shell, window, cx| {
                        // Check the event's native window as well as GPUI's active
                        // handle: never apply a chord to a different window.
                        use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
                        let Ok(raw) = window.window_handle() else {
                            return false;
                        };
                        let RawWindowHandle::AppKit(raw) = raw.as_raw() else {
                            return false;
                        };
                        let view = raw.ns_view.as_ptr().cast::<AnyObject>();
                        let native_window: *mut AnyObject = msg_send![view, window];
                        if native_window != event_window {
                            return false;
                        }
                        if voice {
                            shell.toggle_dictation_from_native(window, cx)
                        } else if let Some(command) = zoom {
                            shell.apply_pane_zoom(command, cx)
                        } else {
                            selection.is_some_and(|selection| {
                                shell.select_tab_from_shortcut(selection, cx)
                            })
                        }
                    })
                    .unwrap_or(false)
            });
            if handled {
                std::ptr::null_mut()
            } else {
                event
            }
        }
    });
    // SAFETY: NSEvent copies the block; the retained token lives with the App.
    let token: Retained<AnyObject> = unsafe {
        msg_send![class!(NSEvent), addLocalMonitorForEventsMatchingMask: (1usize << 10), handler: &*handler]
    };
    cx.set_global(Monitor(token));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(items: &[MenuItem]) -> Vec<Option<&str>> {
        items
            .iter()
            .map(|item| match item {
                MenuItem::Separator => None,
                MenuItem::Submenu(menu) => Some(menu.name.as_ref()),
                MenuItem::SystemMenu(menu) => Some(menu.name.as_ref()),
                MenuItem::Action { name, .. } => Some(name.as_ref()),
            })
            .collect()
    }

    #[test]
    fn fullscreen_menu_describes_the_next_action_in_both_locales() {
        use ui_core::i18n::Locale;
        assert_eq!(
            labels(&menus_for(false, Locale::En)[2].items),
            [
                Some("Zoom In"),
                Some("Zoom Out"),
                Some("Actual Size"),
                None,
                Some("Maximize pane"),
                Some("Enter Full Screen")
            ]
        );
        assert_eq!(
            labels(&menus_for(true, Locale::En)[2].items),
            [
                Some("Zoom In"),
                Some("Zoom Out"),
                Some("Actual Size"),
                None,
                Some("Maximize pane"),
                Some("Exit Full Screen")
            ]
        );
        assert_eq!(
            labels(&menus_for(true, Locale::Ja)[2].items),
            [
                Some("拡大"),
                Some("縮小"),
                Some("実際のサイズ"),
                None,
                Some("ペインを最大化"),
                Some("フルスクリーンを解除")
            ]
        );
    }

    #[test]
    fn japanese_menus_include_app_edit_and_window_actions() {
        let menus = menus_for(false, ui_core::i18n::Locale::Ja);
        assert_eq!(
            menus
                .iter()
                .map(|menu| menu.name.as_ref())
                .collect::<Vec<_>>(),
            ["Chro", "編集", "表示", "ウインドウ"]
        );
        assert!(labels(&menus[0].items).contains(&Some("Chro を終了")));
        assert!(labels(&menus[1].items).contains(&Some("すべてを選択")));
        assert!(labels(&menus[3].items).contains(&Some("タブを閉じる")));
    }

    #[test]
    fn tab_switching_menu_labels_are_localized() {
        for (locale, next, previous) in [
            (ui_core::i18n::Locale::En, "Next Tab", "Previous Tab"),
            (ui_core::i18n::Locale::Ja, "次のタブ", "前のタブ"),
        ] {
            let menus = menus_for(false, locale);
            let window = labels(&menus[3].items);
            assert!(window.contains(&Some(next)));
            assert!(window.contains(&Some(previous)));
        }
    }

    #[test]
    fn menu_shape_matches_the_pinned_native_shell() {
        let menus = menus();
        assert_eq!(
            menus
                .iter()
                .map(|menu| menu.name.as_ref())
                .collect::<Vec<_>>(),
            ["Chro", "Edit", "View", "Window"]
        );
        assert_eq!(menus[0].items.len(), 9);
        assert_eq!(menus[1].items.len(), 7);
        assert_eq!(menus[2].items.len(), 6);
        assert_eq!(menus[3].items.len(), 10);
        assert_eq!(
            labels(&menus[0].items),
            [
                Some("About Chro"),
                None,
                Some("Services"),
                None,
                Some("Hide Chro"),
                Some("Hide Others"),
                Some("Show All"),
                None,
                Some("Quit Chro"),
            ]
        );
        assert_eq!(
            labels(&menus[1].items),
            [
                Some("Undo"),
                Some("Redo"),
                None,
                Some("Cut"),
                Some("Copy"),
                Some("Paste"),
                Some("Select All"),
            ]
        );
        assert_eq!(
            labels(&menus[2].items),
            [
                Some("Zoom In"),
                Some("Zoom Out"),
                Some("Actual Size"),
                None,
                Some("Maximize pane"),
                Some("Enter Full Screen")
            ]
        );
        assert_eq!(
            labels(&menus[3].items),
            [
                Some("Minimize"),
                Some("Zoom"),
                None,
                Some("Next Tab"),
                Some("Previous Tab"),
                None,
                Some("Close Tab"),
                Some("Close Window"),
                None,
                Some("Bring All to Front"),
            ]
        );
    }
}
