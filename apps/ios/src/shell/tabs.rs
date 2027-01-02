//! The workspace's root tabs and the bar at the bottom that switches between
//! them. On the phone the bar is the system tab bar (`bridge::tab_bar`); the
//! development window draws its own.
use crate::bridge::tab_bar::{BarItem, BarState, SystemTabBar};
use crate::theme::{Appearance, TextStyle, TextStyled, Theme, ThemeExt};
use crate::ui::{glyphs, icon};
use futures::channel::mpsc::UnboundedReceiver;
use gpui::{
    div, prelude::*, px, AnyElement, App, IntoElement, Pixels, SharedString, Window, WindowInsets,
};
use std::rc::Rc;

/// A root screen of the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Tab {
    /// The session list.
    #[default]
    Sessions,
    /// Questions waiting and unread results.
    Inbox,
    /// Scheduled automations.
    Automations,
    /// Sessions and projects by name.
    Search,
}

impl Tab {
    /// The tabs in the bar's order.
    pub const ALL: [Tab; 4] = [Tab::Sessions, Tab::Inbox, Tab::Automations, Tab::Search];

    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|tab| *tab == self)
            .expect("every tab is in the bar")
    }

    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    pub fn title(self) -> &'static str {
        match self {
            Tab::Sessions => "Sessions",
            Tab::Inbox => "Inbox",
            Tab::Automations => "Automations",
            Tab::Search => "Search",
        }
    }

    /// The system symbol the phone's bar shows.
    fn symbol(self) -> &'static str {
        match self {
            Tab::Sessions => "bubble.left.and.bubble.right",
            Tab::Inbox => "tray",
            Tab::Automations => "calendar.badge.clock",
            Tab::Search => "magnifyingglass",
        }
    }

    /// The glyph the development window's bar draws.
    fn glyph(self, size: f32, color: gpui::Hsla) -> AnyElement {
        match self {
            Tab::Sessions => icon("message-square", size, color).into_any_element(),
            Tab::Inbox => glyphs::glyph("brand/inbox-tray.svg", size, color).into_any_element(),
            Tab::Automations => icon("calendar-check", size, color).into_any_element(),
            Tab::Search => icon("search", size, color).into_any_element(),
        }
    }
}

/// The count on each tab's badge, in the bar's order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TabBadges {
    pub inbox: usize,
    pub automations: usize,
}

impl TabBadges {
    fn count(&self, tab: Tab) -> usize {
        match tab {
            Tab::Inbox => self.inbox,
            Tab::Automations => self.automations,
            Tab::Sessions | Tab::Search => 0,
        }
    }

    /// What a badge reads: nothing at zero, "99+" past two digits.
    fn label(&self, tab: Tab) -> Option<String> {
        match self.count(tab) {
            0 => None,
            count @ 1..=99 => Some(count.to_string()),
            _ => Some("99+".into()),
        }
    }
}

/// The bar's height above the home indicator.
pub const BAR_HEIGHT: f32 = 49.;

/// How much of a tab's screen the bar covers from the bottom edge. While the
/// keyboard is up it covers the bar, so the keyboard's height is the answer.
pub fn covered_bottom_for_window(window: &mut Window) -> Pixels {
    crate::bridge::keyboard::live_ime_bottom(window)
        .max(window.insets().safe_area.bottom + px(BAR_HEIGHT))
}

pub fn covered_bottom(insets: &WindowInsets) -> Pixels {
    if insets.ime.bottom > Pixels::ZERO {
        insets.ime.bottom
    } else {
        insets.safe_area.bottom + px(BAR_HEIGHT)
    }
}

/// Called with the tab a tap chose.
pub type OnSelect = Rc<dyn Fn(Tab, &mut Window, &mut App)>;

/// The bar over the bottom of the workspace's root screen.
pub struct TabBar {
    system: SystemTabBar,
}

impl TabBar {
    /// The bar and the tabs tapped on the phone's system bar.
    pub fn new(window: &Window) -> (Self, UnboundedReceiver<usize>) {
        let items: Vec<BarItem> = Tab::ALL
            .iter()
            .map(|tab| BarItem {
                title: tab.title(),
                symbol: tab.symbol(),
            })
            .collect();
        let (system, taps) = SystemTabBar::new(&items, window);
        (Self { system }, taps)
    }

    /// The bar, to be placed over the bottom edge of the root screen: it
    /// reaches the window's edge, under the home indicator.
    pub fn element(
        &self,
        selected: Tab,
        badges: TabBadges,
        on_select: OnSelect,
        window: &Window,
        cx: &App,
    ) -> impl IntoElement {
        let safe_bottom = window.insets().safe_area.bottom;
        let place = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(px(BAR_HEIGHT) + safe_bottom);
        if SystemTabBar::AVAILABLE {
            self.system.update(BarState {
                selected: selected.index(),
                badges: Tab::ALL.iter().map(|tab| badges.label(*tab)).collect(),
                dark: cx.global::<Theme>().appearance == Appearance::Dark,
                tint: cx.palette().primary.into(),
            });
            return place.child(self.system.element());
        }
        place.child(drawn_bar(selected, badges, on_select, safe_bottom, cx))
    }
}

/// The development window's bar: the same tabs, drawn by GPUI.
fn drawn_bar(
    selected: Tab,
    badges: TabBadges,
    on_select: OnSelect,
    safe_bottom: Pixels,
    cx: &App,
) -> impl IntoElement {
    let p = cx.palette().clone();
    div()
        .id("tab-bar")
        .size_full()
        .pb(safe_bottom)
        .flex()
        .flex_row()
        .bg(p.bg)
        .border_t_1()
        .border_color(p.border)
        // Taps on the bar do not reach the list under it.
        .occlude()
        .children(Tab::ALL.into_iter().map(|tab| {
            let color = if tab == selected { p.primary } else { p.t300 };
            let on_select = on_select.clone();
            div()
                .id(SharedString::from(format!("tab-{}", tab.title())))
                .flex_1()
                .h_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(3.))
                .child(div().relative().child(tab.glyph(22., color)).when_some(
                    badges.label(tab),
                    |glyph, label| {
                        glyph.child(
                            div()
                                .absolute()
                                .left(px(14.))
                                .top(px(-5.))
                                .min_w(px(16.))
                                .h(px(16.))
                                .px(px(4.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .bg(p.destructive)
                                .text_style(TextStyle::new(10.5).weight(600.))
                                .text_color(gpui::white())
                                .child(label),
                        )
                    },
                ))
                .child(
                    div()
                        .text_style(TextStyle::new(10.).weight(500.))
                        .text_color(color)
                        .child(tab.title()),
                )
                .on_click(move |_, window, cx| on_select(tab, window, cx))
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Edges;

    #[test]
    fn a_tab_is_found_by_its_place_in_the_bar() {
        for (index, tab) in Tab::ALL.into_iter().enumerate() {
            assert_eq!(tab.index(), index);
            assert_eq!(Tab::from_index(index), Some(tab));
        }
        assert_eq!(Tab::from_index(Tab::ALL.len()), None);
        assert_eq!(Tab::default(), Tab::Sessions);
    }

    #[test]
    fn badges_show_counts_and_nothing_at_zero() {
        let badges = TabBadges {
            inbox: 3,
            automations: 120,
        };
        assert_eq!(badges.label(Tab::Inbox).as_deref(), Some("3"));
        assert_eq!(badges.label(Tab::Automations).as_deref(), Some("99+"));
        assert_eq!(badges.label(Tab::Sessions), None);
        assert_eq!(TabBadges::default().label(Tab::Inbox), None);
    }

    #[test]
    fn the_bar_covers_its_height_above_the_home_indicator_and_the_keyboard_covers_the_bar() {
        let mut insets = WindowInsets {
            safe_area: Edges {
                bottom: px(34.),
                ..Edges::default()
            },
            ..WindowInsets::default()
        };
        assert_eq!(covered_bottom(&insets), px(34. + BAR_HEIGHT));
        insets.ime.bottom = px(336.);
        assert_eq!(covered_bottom(&insets), px(336.));
    }
}
