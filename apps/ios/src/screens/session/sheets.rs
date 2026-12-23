//! The session screen's sheets: References, the delegated sessions, the branch
//! chip's facts, and the message navigator.
mod artifacts;
mod delegations;
mod references;

use super::colors::alpha;
use super::SessionScreen;
use crate::shell::Sheets;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::{icon, sheet_header, text};
use gpui::{
    div, prelude::*, px, AnyElement, App, Context, Entity, IntoElement, SharedString, WeakEntity,
    Window,
};

fn close(sheets: &Entity<Sheets>) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    let sheets = sheets.clone();
    move |_, _, cx| sheets.update(cx, |sheets, cx| sheets.dismiss(cx))
}

/// `.sheet-h` with the count's badge beside the title.
fn counted_header(title: &str, count: usize, sheets: &Entity<Sheets>, cx: &App) -> AnyElement {
    let p = cx.palette().clone();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .min_h(px(48.))
        .pl(px(14.))
        .pr(px(8.))
        .pt(px(2.))
        .pb(px(6.))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .text_style(text::SHEET_TITLE)
                        .text_color(p.fg)
                        .child(title.to_owned()),
                )
                .child(
                    div()
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .bg(p.muted)
                        .text_style(TextStyle::new(11.).weight(500.))
                        .text_color(p.t300)
                        .child(count.to_string()),
                ),
        )
        .child(
            div()
                .id("sheet-done")
                .min_h(px(44.))
                .px(px(8.))
                .flex()
                .items_center()
                .text_style(text::DONE)
                .text_color(p.primary)
                .active(|s| s.opacity(0.6))
                .on_click(close(sheets))
                .child("Done"),
        )
        .into_any_element()
}

/// A sheet's title over what it is about, and a round close button.
fn titled_header(
    title: &'static str,
    subtitle: String,
    sheets: &Entity<Sheets>,
    cx: &App,
) -> AnyElement {
    let p = cx.palette().clone();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .pl(px(20.))
        .pr(px(16.))
        .pt(px(6.))
        .pb(px(10.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_style(TextStyle::new(15.).weight(650.).line_height(1.3))
                        .text_color(p.fg)
                        .child(title),
                )
                .child(
                    super::relations::ellipsis(subtitle)
                        .text_style(TextStyle::new(12.).line_height(1.3))
                        .text_color(p.t300),
                ),
        )
        .child(
            div()
                .id("sheet-close")
                .size(px(44.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .active(|s| s.opacity(0.6))
                .on_click(close(sheets))
                .child(
                    crate::ui::elevation::glass(div(), cx)
                        .size(px(34.))
                        .rounded(px(17.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("x", 16., p.fg)),
                ),
        )
        .into_any_element()
}

/// Closes the sheet and opens `id`'s conversation.
fn open_related(
    id: String,
    screen: WeakEntity<SessionScreen>,
    sheets: Entity<Sheets>,
) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    move |_, window, cx| {
        sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
        screen
            .update(cx, |screen, cx| screen.open_session(id.clone(), window, cx))
            .ok();
    }
}

/// `17 sessions`
fn sessions_label(count: usize) -> String {
    format!(
        "{count} {}",
        if count == 1 { "session" } else { "sessions" }
    )
}

/// A 48pt sheet row.
fn sheet_row(id: SharedString, enabled: bool, cx: &App) -> gpui::Stateful<gpui::Div> {
    let p = cx.palette().clone();
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.))
        .w_full()
        .min_h(px(48.))
        .px(px(10.))
        .py(px(4.))
        .rounded(px(6.))
        .text_style(text::MENU_ITEM)
        .when(enabled, |row| row.active(|s| s.bg(p.muted)))
}

/// Long-press on the branch chip: its tooltip rows.
#[derive(Clone)]
pub struct BranchFacts {
    pub branch: String,
    pub uses_worktree: bool,
    pub from: Option<String>,
    pub short_id: String,
}

impl BranchFacts {
    pub fn with_sheets(self, sheets: Entity<Sheets>) -> BranchFactsSheet {
        BranchFactsSheet {
            facts: self,
            sheets,
        }
    }
}

pub struct BranchFactsSheet {
    facts: BranchFacts,
    sheets: Entity<Sheets>,
}

impl Render for BranchFactsSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let fact = |key: &'static str, value: String, mono: bool| {
            div()
                .flex()
                .flex_row()
                .gap(px(12.))
                .text_color(p.fg)
                .child(div().w(px(84.)).flex_none().text_color(p.t300).child(key))
                .child(
                    div()
                        .when(mono, |v| v.text_style(TextStyle::new(14.).mono()))
                        .child(value),
                )
        };
        let facts = &self.facts;
        div()
            .flex()
            .flex_col()
            .child(sheet_header(facts.branch.clone(), close(&self.sheets), cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .px(px(18.))
                    .pt(px(4.))
                    .pb(px(10.))
                    .text_style(TextStyle::new(14.))
                    .child(fact(
                        "Execution",
                        if facts.uses_worktree {
                            "Worktree"
                        } else {
                            "Local checkout"
                        }
                        .into(),
                        false,
                    ))
                    .when_some(facts.from.clone(), |list, from| {
                        list.child(fact("From", from, false))
                    })
                    .child(fact("ID", facts.short_id.clone(), true)),
            )
    }
}

/// Target of one entry in the message navigator: a turn already rendered in
/// `screen.rows`, or an earlier turn in the run window whose log will replay on
/// demand before jumping to it.
#[derive(Clone, Debug)]
pub enum NavTarget {
    LoadedRow(String),
    EarlierRun(String),
}

#[derive(Clone, Debug)]
pub struct NavItem {
    pub target: NavTarget,
    pub label: String,
    pub active: bool,
}

/// The message navigator's list: jump to any past prompt.
pub struct MessageNav {
    pub items: Vec<NavItem>,
    pub has_older_beyond_items: bool,
    pub screen: WeakEntity<SessionScreen>,
    pub sheets: Entity<Sheets>,
}

impl Render for MessageNav {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        div()
            .flex()
            .flex_col()
            .child(counted_header(
                "Jump to a past message",
                self.items.len(),
                &self.sheets,
                cx,
            ))
            .child(
                div()
                    .id("message-nav-list")
                    .max_h(px(460.))
                    .overflow_y_scroll()
                    .px(px(8.))
                    .pt(px(4.))
                    .pb(px(8.))
                    .flex()
                    .flex_col()
                    .when(self.has_older_beyond_items, |list| {
                        let (screen, sheets) = (self.screen.clone(), self.sheets.clone());
                        list.child(
                            sheet_row("message-nav-load-older".into(), true, cx)
                                .text_color(p.primary)
                                .child(icon("arrow-up", 15., p.primary))
                                .child("Load older messages…")
                                .on_click(move |_, _, cx| {
                                    sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
                                    screen.update(cx, |screen, cx| screen.load_earlier(cx)).ok();
                                }),
                        )
                    })
                    .children(self.items.iter().enumerate().map(|(n, item)| {
                        let (screen, sheets, target) = (
                            self.screen.clone(),
                            self.sheets.clone(),
                            item.target.clone(),
                        );
                        let is_active = item.active;
                        sheet_row(SharedString::from(format!("message-nav-{n}")), true, cx)
                            .when(is_active, |row| row.bg(alpha(p.primary, 0.08)))
                            .text_color(if is_active { p.fg } else { p.t200 })
                            .child(
                                div()
                                    .w(px(22.))
                                    .flex_none()
                                    .text_style(TextStyle::new(11.5).mono())
                                    .text_color(if is_active { p.primary } else { p.t300 })
                                    .child(format!("{}", n + 1)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .when(is_active, |d| d.font_weight(gpui::FontWeight(500.)))
                                    .child(item.label.clone()),
                            )
                            .on_click(move |_, _, cx| {
                                sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
                                screen
                                    .update(cx, |screen, cx| match &target {
                                        NavTarget::LoadedRow(key) => screen.jump_to(key, cx),
                                        NavTarget::EarlierRun(run_id) => {
                                            screen.jump_to_earlier_run(run_id.clone(), cx)
                                        }
                                    })
                                    .ok();
                            })
                    })),
            )
    }
}
