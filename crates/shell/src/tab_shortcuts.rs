//! Tab-bar navigation, independent of focus, history, or the UI toolkit.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabSelection {
    Next,
    Previous,
    Position(usize),
    Last,
}

/// `tabs` is the rendered bar order, including Home and pinned tabs. Never
/// sort it or substitute recently-used tabs. Positions are one-based.
pub fn select_tab<T: Copy + PartialEq>(
    tabs: &[T],
    active: Option<T>,
    selection: TabSelection,
) -> Option<T> {
    if tabs.is_empty() {
        return None;
    }
    let current = active.and_then(|active| tabs.iter().position(|tab| *tab == active));
    let index = match selection {
        TabSelection::Next => current.map_or(0, |index| (index + 1) % tabs.len()),
        TabSelection::Previous => current.map_or(tabs.len() - 1, |index| {
            (index + tabs.len() - 1) % tabs.len()
        }),
        TabSelection::Position(position) => position.checked_sub(1)?,
        TabSelection::Last => tabs.len() - 1,
    };
    tabs.get(index).copied()
}

#[derive(Clone, Copy, Default)]
pub struct TabModifiers {
    pub control: bool,
    pub command: bool,
    pub alt: bool,
    pub shift: bool,
}

pub fn match_shortcut(key: &str, modifiers: TabModifiers, macos: bool) -> Option<TabSelection> {
    let TabModifiers {
        control,
        command,
        alt,
        shift,
    } = modifiers;
    if control && !command && !alt {
        if key == "tab" {
            return Some(if shift {
                TabSelection::Previous
            } else {
                TabSelection::Next
            });
        }
        if !macos && !shift {
            match key {
                "pagedown" => return Some(TabSelection::Next),
                "pageup" => return Some(TabSelection::Previous),
                _ => {}
            }
        }
    }
    if macos && command && !control {
        if alt && !shift {
            match key {
                "right" | "arrowright" => return Some(TabSelection::Next),
                "left" | "arrowleft" => return Some(TabSelection::Previous),
                _ => {}
            }
        }
        if shift && !alt {
            match key {
                "]" | "}" => return Some(TabSelection::Next),
                "[" | "{" => return Some(TabSelection::Previous),
                _ => {}
            }
        }
    }
    let primary_only = if macos {
        command && !control
    } else {
        control && !command
    };
    if primary_only && !alt && !shift {
        return match key {
            "1" => Some(TabSelection::Position(1)),
            "2" => Some(TabSelection::Position(2)),
            "3" => Some(TabSelection::Position(3)),
            "4" => Some(TabSelection::Position(4)),
            "5" => Some(TabSelection::Position(5)),
            "6" => Some(TabSelection::Position(6)),
            "7" => Some(TabSelection::Position(7)),
            "8" => Some(TabSelection::Position(8)),
            "9" => Some(TabSelection::Last),
            _ => None,
        };
    }
    None
}

pub fn palette_selection(id: &str) -> Option<TabSelection> {
    match id {
        "next-tab" => Some(TabSelection::Next),
        "previous-tab" => Some(TabSelection::Previous),
        "last-tab" => Some(TabSelection::Last),
        _ => id
            .strip_prefix("tab-position-")?
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=8).contains(n))
            .map(TabSelection::Position),
    }
}

pub fn shortcut_hint(selection: TabSelection) -> String {
    let macos = crate::shell::host::platform() == ui_core::host::Platform::Mac;
    match (macos, selection) {
        (true, TabSelection::Next) => "⌃Tab / ⌘⌥→ / ⌘⇧]".into(),
        (true, TabSelection::Previous) => "⌃⇧Tab / ⌘⌥← / ⌘⇧[".into(),
        (false, TabSelection::Next) => "Ctrl+Tab / Ctrl+PageDown".into(),
        (false, TabSelection::Previous) => "Ctrl+Shift+Tab / Ctrl+PageUp".into(),
        (macos, command) => format!(
            "{}{}",
            if macos { "⌘" } else { "Ctrl+" },
            if let TabSelection::Position(n) = command {
                n
            } else {
                9
            }
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_bar_order_includes_home_and_pins_without_grouping_or_mru() {
        // Deliberately interleave pins and kinds just as a dragged bar can.
        let bar = [
            "session",
            "pinned file",
            "Home",
            "terminal",
            "browser",
            "pinned preview",
        ];
        for (index, tab) in bar.iter().enumerate() {
            assert_eq!(
                select_tab(&bar, Some("terminal"), TabSelection::Position(index + 1)),
                Some(*tab)
            );
            assert_eq!(
                select_tab(&bar, Some(*tab), TabSelection::Next),
                Some(bar[(index + 1) % bar.len()])
            );
            assert_eq!(
                select_tab(&bar, Some(*tab), TabSelection::Previous),
                Some(bar[(index + bar.len() - 1) % bar.len()])
            );
        }
        assert_eq!(
            select_tab(&bar, Some("Home"), TabSelection::Last),
            Some("pinned preview")
        );
        let reordered = ["browser", "Home", "session"];
        assert_eq!(
            select_tab(&reordered, Some("browser"), TabSelection::Next),
            Some("Home")
        );
        // A second pane/window supplies its own bar, never the first bar's tabs.
        assert_eq!(
            select_tab(&["other pane"], None, TabSelection::Last),
            Some("other pane")
        );
    }

    #[test]
    fn empty_missing_single_and_absent_positions() {
        for command in [
            TabSelection::Next,
            TabSelection::Previous,
            TabSelection::Last,
            TabSelection::Position(1),
        ] {
            assert_eq!(select_tab::<u8>(&[], None, command), None);
        }
        assert_eq!(select_tab(&[1], Some(1), TabSelection::Next), Some(1));
        assert_eq!(select_tab(&[1], Some(1), TabSelection::Previous), Some(1));
        assert_eq!(select_tab(&[1, 2], None, TabSelection::Next), Some(1));
        assert_eq!(
            select_tab(&[1, 2], Some(99), TabSelection::Previous),
            Some(2)
        );
        assert_eq!(
            select_tab(&[1, 2], Some(1), TabSelection::Position(0)),
            None
        );
        assert_eq!(
            select_tab(&[1, 2], Some(1), TabSelection::Position(3)),
            None
        );
        assert_eq!(
            select_tab(&(1..=12).collect::<Vec<_>>(), Some(1), TabSelection::Last),
            Some(12)
        );
    }

    #[test]
    fn palette_routes_and_hints_cover_every_tab_command() {
        assert_eq!(palette_selection("next-tab"), Some(TabSelection::Next));
        assert_eq!(
            palette_selection("previous-tab"),
            Some(TabSelection::Previous)
        );
        assert_eq!(palette_selection("last-tab"), Some(TabSelection::Last));
        for position in 1..=8 {
            let selection = palette_selection(&format!("tab-position-{position}"));
            assert_eq!(selection, Some(TabSelection::Position(position)));
            assert!(!shortcut_hint(selection.unwrap()).is_empty());
        }
        for id in [
            "new-chat",
            "tab-position-0",
            "tab-position-9",
            "tab-position-x",
        ] {
            assert_eq!(palette_selection(id), None);
        }
    }

    #[test]
    fn chrome_chords_on_both_platforms_and_history_exclusions() {
        for macos in [true, false] {
            let ctrl = TabModifiers {
                control: true,
                ..Default::default()
            };
            assert_eq!(match_shortcut("tab", ctrl, macos), Some(TabSelection::Next));
            assert_eq!(
                match_shortcut(
                    "tab",
                    TabModifiers {
                        shift: true,
                        ..ctrl
                    },
                    macos
                ),
                Some(TabSelection::Previous)
            );
            let primary = TabModifiers {
                command: macos,
                control: !macos,
                ..Default::default()
            };
            for n in 1..=9 {
                assert_eq!(
                    match_shortcut(&n.to_string(), primary, macos),
                    Some(if n == 9 {
                        TabSelection::Last
                    } else {
                        TabSelection::Position(n)
                    })
                );
            }
            for key in ["[", "]", "a", "0", "tab"] {
                if !macos && key == "tab" {
                    continue;
                }
                assert_eq!(match_shortcut(key, primary, macos), None, "{key}");
            }
            for modifiers in [
                TabModifiers::default(),
                TabModifiers {
                    alt: true,
                    ..primary
                },
                TabModifiers {
                    shift: true,
                    ..primary
                },
                TabModifiers {
                    control: true,
                    command: true,
                    ..Default::default()
                },
            ] {
                assert_eq!(match_shortcut("1", modifiers, macos), None);
            }
            assert_eq!(
                match_shortcut("tab", TabModifiers { alt: true, ..ctrl }, macos),
                None
            );
            for (key, expected) in [
                ("right", TabSelection::Next),
                ("left", TabSelection::Previous),
            ] {
                assert_eq!(
                    match_shortcut(
                        key,
                        TabModifiers {
                            command: true,
                            alt: true,
                            ..Default::default()
                        },
                        macos
                    ),
                    macos.then_some(expected)
                );
            }
            for (key, expected) in [
                ("[", TabSelection::Previous),
                ("{", TabSelection::Previous),
                ("]", TabSelection::Next),
                ("}", TabSelection::Next),
            ] {
                assert_eq!(
                    match_shortcut(
                        key,
                        TabModifiers {
                            command: true,
                            shift: true,
                            ..Default::default()
                        },
                        macos
                    ),
                    macos.then_some(expected)
                );
            }
            assert_eq!(
                match_shortcut("pagedown", ctrl, macos),
                (!macos).then_some(TabSelection::Next)
            );
            assert_eq!(
                match_shortcut("pageup", ctrl, macos),
                (!macos).then_some(TabSelection::Previous)
            );
        }
    }
}
