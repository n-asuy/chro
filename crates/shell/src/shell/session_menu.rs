//! The session menu: the actions on one session. It opens from the session's
//! sidebar row (right-click) and from the `⋯` at the end of the session's
//! header, and both openers show the same items.
//!
//! This module owns what the menu lists and how the keyboard and pointer move
//! through it; the shell renders the items and performs the chosen action.

use backend_protocol::TaskId;
use gpui::{Bounds, Pixels, Point, Size};

/// Where the menu hangs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum SessionMenuAnchor {
    /// A right-click: the menu starts at the pointer.
    Pointer(Point<Pixels>),
    /// The header's `⋯`: the menu hangs below it, right-aligned with it.
    Button(Bounds<Pixels>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SessionMenuItem {
    Rename,
    TogglePin,
    Continue,
    OpenIn,
    Archive,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SessionSubmenu {
    /// "Continue in new session" and "Continue in new worktree".
    Continue,
    /// One entry per application that can open the session's folder, then
    /// "Copy path".
    OpenIn,
}

/// What a key or click asks the shell to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SessionMenuCommand {
    /// Only the menu's own state changed.
    Redraw,
    Close,
    Run(SessionMenuItem),
    /// The entry at this index of the submenu was chosen.
    Choose(SessionSubmenu, usize),
}

const CONTINUE_ENTRIES: usize = 2;
/// Gap between the header's `⋯` and the menu hanging below it.
const HEADER_GAP: f32 = 4.0;
const VIEWPORT_MARGIN: f32 = 8.0;

/// Where a menu of `size` opens for `anchor` inside `viewport`.
pub(super) fn placement(
    anchor: SessionMenuAnchor,
    viewport: Size<Pixels>,
    size: Size<f32>,
) -> ui_core::OverlayPlacement {
    let (anchor, align, side_offset) = match anchor {
        SessionMenuAnchor::Pointer(point) => (
            ui_core::OverlayRect {
                x: f32::from(point.x),
                y: f32::from(point.y),
                width: 0.0,
                height: 0.0,
            },
            ui_core::OverlayAlign::Start,
            0.0,
        ),
        SessionMenuAnchor::Button(bounds) => (
            ui_core::OverlayRect {
                x: f32::from(bounds.origin.x),
                y: f32::from(bounds.origin.y),
                width: f32::from(bounds.size.width),
                height: f32::from(bounds.size.height),
            },
            ui_core::OverlayAlign::End,
            HEADER_GAP,
        ),
    };
    ui_core::place_overlay(ui_core::OverlayPlacementRequest {
        viewport: ui_core::OverlayRect {
            x: 0.0,
            y: 0.0,
            width: f32::from(viewport.width),
            height: f32::from(viewport.height),
        },
        anchor,
        overlay_width: size.width,
        overlay_height: size.height,
        preferred_side: ui_core::OverlaySide::Bottom,
        align,
        side_offset,
        collision_padding: VIEWPORT_MARGIN,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SessionMenu {
    pub task_id: TaskId,
    pub anchor: SessionMenuAnchor,
    pub pinned: bool,
    /// The session belongs to a repository, so it can continue in a new
    /// worktree as well as in a new session.
    pub can_use_worktree: bool,
    /// Entries of the Open in submenu. Zero hides the item: the session has
    /// no folder on this machine, or the host cannot open applications.
    pub open_in_entries: usize,
    pub active_index: usize,
    pub submenu: Option<SessionSubmenu>,
    pub submenu_active_index: usize,
}

impl SessionMenu {
    pub(super) fn new(
        task_id: TaskId,
        anchor: SessionMenuAnchor,
        pinned: bool,
        can_use_worktree: bool,
        open_in_entries: usize,
    ) -> Self {
        Self {
            task_id,
            anchor,
            pinned,
            can_use_worktree,
            open_in_entries,
            active_index: 0,
            submenu: None,
            submenu_active_index: 0,
        }
    }

    pub(super) fn items(&self) -> Vec<SessionMenuItem> {
        use SessionMenuItem::*;
        [Rename, TogglePin, Continue, OpenIn, Archive, Delete]
            .into_iter()
            .filter(|item| *item != OpenIn || self.open_in_entries > 0)
            .collect()
    }

    /// The destructive items sit below a separator.
    pub(super) fn separated(item: SessionMenuItem) -> bool {
        item == SessionMenuItem::Archive
    }

    pub(super) fn submenu_of(&self, item: SessionMenuItem) -> Option<SessionSubmenu> {
        match item {
            SessionMenuItem::Continue if self.can_use_worktree => Some(SessionSubmenu::Continue),
            SessionMenuItem::OpenIn if self.open_in_entries > 0 => Some(SessionSubmenu::OpenIn),
            _ => None,
        }
    }

    pub(super) fn submenu_len(&self, submenu: SessionSubmenu) -> usize {
        match submenu {
            SessionSubmenu::Continue => CONTINUE_ENTRIES,
            SessionSubmenu::OpenIn => self.open_in_entries,
        }
    }

    /// The pointer entered the item at `index`: it becomes active, and its
    /// submenu, if it has one, opens.
    pub(super) fn hover(&mut self, index: usize) {
        let Some(item) = self.items().get(index).copied() else {
            return;
        };
        self.active_index = index;
        let submenu = self.submenu_of(item);
        if submenu != self.submenu {
            self.submenu = submenu;
            self.submenu_active_index = 0;
        }
    }

    pub(super) fn hover_submenu(&mut self, index: usize) {
        if let Some(submenu) = self.submenu {
            if index < self.submenu_len(submenu) {
                self.submenu_active_index = index;
            }
        }
    }

    /// A click on, or Enter over, the item at `index`.
    pub(super) fn activate(&mut self, index: usize) -> SessionMenuCommand {
        let Some(item) = self.items().get(index).copied() else {
            return SessionMenuCommand::Redraw;
        };
        self.active_index = index;
        match self.submenu_of(item) {
            Some(submenu) => {
                self.submenu = Some(submenu);
                self.submenu_active_index = 0;
                SessionMenuCommand::Redraw
            }
            None => SessionMenuCommand::Run(item),
        }
    }

    /// `None` leaves the key to the rest of the shell.
    pub(super) fn key(&mut self, key: &str) -> Option<SessionMenuCommand> {
        if let Some(submenu) = self.submenu {
            let len = self.submenu_len(submenu);
            return match key {
                "escape" | "left" | "arrowleft" => {
                    self.submenu = None;
                    Some(SessionMenuCommand::Redraw)
                }
                "up" | "arrowup" => {
                    self.submenu_active_index = previous(self.submenu_active_index, len);
                    Some(SessionMenuCommand::Redraw)
                }
                "down" | "arrowdown" => {
                    self.submenu_active_index = next(self.submenu_active_index, len);
                    Some(SessionMenuCommand::Redraw)
                }
                "enter" | "return" | "space" => Some(SessionMenuCommand::Choose(
                    submenu,
                    self.submenu_active_index,
                )),
                _ => None,
            };
        }
        let len = self.items().len();
        match key {
            "escape" => Some(SessionMenuCommand::Close),
            "up" | "arrowup" => {
                self.active_index = previous(self.active_index, len);
                Some(SessionMenuCommand::Redraw)
            }
            "down" | "arrowdown" => {
                self.active_index = next(self.active_index, len);
                Some(SessionMenuCommand::Redraw)
            }
            "right" | "arrowright" => {
                let item = self.items()[self.active_index.min(len - 1)];
                let submenu = self.submenu_of(item)?;
                self.submenu = Some(submenu);
                self.submenu_active_index = 0;
                Some(SessionMenuCommand::Redraw)
            }
            "enter" | "return" | "space" => Some(self.activate(self.active_index)),
            _ => None,
        }
    }
}

fn previous(index: usize, len: usize) -> usize {
    index.checked_sub(1).unwrap_or(len.saturating_sub(1))
}

fn next(index: usize, len: usize) -> usize {
    (index + 1) % len.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px};
    use uuid::Uuid;
    use SessionMenuItem::*;

    fn menu(can_use_worktree: bool, open_in_entries: usize) -> SessionMenu {
        SessionMenu::new(
            TaskId::from_uuid(Uuid::from_u128(7)),
            SessionMenuAnchor::Pointer(point(px(10.0), px(20.0))),
            false,
            can_use_worktree,
            open_in_entries,
        )
    }

    #[test]
    fn the_header_menu_hangs_below_its_button_flush_with_its_right_edge() {
        let button = Bounds::new(point(px(794.0), px(50.0)), gpui::size(px(26.0), px(28.0)));
        let placed = placement(
            SessionMenuAnchor::Button(button),
            gpui::size(px(1000.0), px(800.0)),
            gpui::size(184.0, 180.0),
        );
        assert_eq!((placed.x, placed.y), (820.0 - 184.0, 82.0));
    }

    #[test]
    fn a_pointer_menu_starts_at_the_pointer_and_stays_inside_the_window() {
        let viewport = gpui::size(px(1000.0), px(800.0));
        let size = gpui::size(184.0, 180.0);
        let at = |x: f32, y: f32| {
            let placed = placement(
                SessionMenuAnchor::Pointer(point(px(x), px(y))),
                viewport,
                size,
            );
            (placed.x, placed.y)
        };
        assert_eq!(at(100.0, 200.0), (100.0, 200.0));
        let (x, y) = at(990.0, 790.0);
        assert!(x + 184.0 <= 1000.0 - VIEWPORT_MARGIN, "{x}");
        assert!(y + 180.0 <= 800.0, "{y}");
    }

    #[test]
    fn lists_open_in_only_when_the_session_can_be_opened() {
        assert_eq!(
            menu(true, 8).items(),
            vec![Rename, TogglePin, Continue, OpenIn, Archive, Delete]
        );
        assert_eq!(
            menu(true, 0).items(),
            vec![Rename, TogglePin, Continue, Archive, Delete]
        );
    }

    #[test]
    fn hovering_an_item_with_a_submenu_opens_it_and_leaving_closes_it() {
        let mut menu = menu(true, 8);
        menu.hover(3);
        assert_eq!(menu.submenu, Some(SessionSubmenu::OpenIn));
        menu.hover_submenu(5);
        assert_eq!(menu.submenu_active_index, 5);
        // Moving within the same item keeps the submenu's selection.
        menu.hover(3);
        assert_eq!(menu.submenu_active_index, 5);
        menu.hover(2);
        assert_eq!(menu.submenu, Some(SessionSubmenu::Continue));
        assert_eq!(menu.submenu_active_index, 0);
        menu.hover(4);
        assert_eq!(menu.submenu, None);
    }

    #[test]
    fn continue_runs_directly_outside_a_repository() {
        let mut menu = menu(false, 8);
        assert_eq!(menu.activate(2), SessionMenuCommand::Run(Continue));
        assert_eq!(menu.submenu, None);
        menu.hover(2);
        assert_eq!(menu.submenu, None);
    }

    #[test]
    fn arrow_keys_wrap_over_the_listed_items() {
        let mut menu = menu(true, 0);
        assert_eq!(menu.key("up"), Some(SessionMenuCommand::Redraw));
        assert_eq!(menu.items()[menu.active_index], Delete);
        assert_eq!(menu.key("down"), Some(SessionMenuCommand::Redraw));
        assert_eq!(menu.items()[menu.active_index], Rename);
        assert_eq!(menu.key("enter"), Some(SessionMenuCommand::Run(Rename)));
        assert_eq!(menu.key("escape"), Some(SessionMenuCommand::Close));
        assert_eq!(menu.key("x"), None);
    }

    #[test]
    fn the_keyboard_opens_chooses_in_and_leaves_a_submenu() {
        let mut menu = menu(true, 3);
        menu.active_index = 3;
        assert_eq!(menu.key("right"), Some(SessionMenuCommand::Redraw));
        assert_eq!(menu.submenu, Some(SessionSubmenu::OpenIn));
        assert_eq!(menu.key("up"), Some(SessionMenuCommand::Redraw));
        assert_eq!(menu.submenu_active_index, 2);
        assert_eq!(
            menu.key("enter"),
            Some(SessionMenuCommand::Choose(SessionSubmenu::OpenIn, 2))
        );
        assert_eq!(menu.key("left"), Some(SessionMenuCommand::Redraw));
        assert_eq!(menu.submenu, None);
        // An item without a submenu ignores the right arrow.
        menu.active_index = 0;
        assert_eq!(menu.key("right"), None);
    }

    #[test]
    fn enter_on_an_item_with_a_submenu_opens_it_instead_of_running() {
        let mut menu = menu(true, 3);
        menu.active_index = 2;
        assert_eq!(menu.key("enter"), Some(SessionMenuCommand::Redraw));
        assert_eq!(menu.submenu, Some(SessionSubmenu::Continue));
        assert_eq!(menu.key("down"), Some(SessionMenuCommand::Redraw));
        assert_eq!(
            menu.key("space"),
            Some(SessionMenuCommand::Choose(SessionSubmenu::Continue, 1))
        );
    }
}
