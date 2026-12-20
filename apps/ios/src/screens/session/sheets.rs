//! The session screen's sheets: References, the branch chip's facts, and the
//! message navigator.
mod artifacts;

use super::colors::alpha;
use super::SessionScreen;
use crate::services::conversation::{Reference, ReferencesState};
use crate::shell::Sheets;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::{icon, sheet_header, text};
use gpui::{
    div, prelude::*, px, AnyElement, AnyView, App, Context, Entity, IntoElement, SharedString,
    WeakEntity, Window,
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

/// The Refs button (`session_references_popover`): the session's references
/// and their count. Not offered while the desktop's flag is off.
pub fn refs_button(
    screen: &SessionScreen,
    shown: &crate::services::conversation::SessionConversation,
    cx: &mut Context<SessionScreen>,
) -> Option<AnyElement> {
    if !screen.offers_references() {
        return None;
    }
    let p = cx.palette().clone();
    let loading = shown.references_state == ReferencesState::Loading && shown.references.is_empty();
    let total = shown.references.len().to_string();
    let count = || {
        div()
            .px(px(6.))
            .py(px(2.))
            .rounded(px(4.))
            .bg(p.muted)
            .child(if loading {
                fluid_ui::spinner::spinner(p.t300, 12.).into_any_element()
            } else {
                div()
                    .text_style(TextStyle::new(11.).weight(500.))
                    .child(total.clone())
                    .into_any_element()
            })
    };
    let shell = screen.shell.clone();
    let this = cx.entity().downgrade();
    let open = std::rc::Rc::new(move |cx: &mut App| {
        if let Some(screen) = this.upgrade() {
            if let Some(feed) = &screen.read(cx).feed {
                feed.reload_references();
            }
            let sheets = shell.sheets.clone();
            let view: AnyView = cx
                .new(|cx| ReferencesSheet::new(screen.clone(), sheets, cx))
                .into();
            shell
                .sheets
                .update(cx, |sheets, cx| sheets.present(view, false, cx));
        }
    });
    let button = |id: &'static str, word: bool| {
        let open = open.clone();
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .h(px(40.))
            .px(px(8.))
            .rounded(px(4.))
            .text_style(TextStyle::new(13.5).weight(500.))
            .text_color(p.t300)
            .active(|s| s.bg(p.pressed))
            .child(icon("link-2", 18., p.t300))
            .when(word, |button| button.child("Refs"))
            .child(count())
            .on_click(move |_, _, cx| open(cx))
    };
    // At large text the word goes before the count does: an icon and a number
    // read, "…" does not.
    Some(
        crate::ui::fits::first_that_fits(button("refs", true), button("refs-compact", false))
            .into_any_element(),
    )
}

/// The Refs popover as a sheet: the sessions this one relates to and the paths
/// it uses. A session opens; a path opens once the desktop confirms it exists.
pub struct ReferencesSheet {
    screen: Entity<SessionScreen>,
    sheets: Entity<Sheets>,
    /// The paths resolution was asked for.
    asked: Vec<String>,
}

impl ReferencesSheet {
    pub fn new(
        screen: Entity<SessionScreen>,
        sheets: Entity<Sheets>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&screen, |_, _, cx| cx.notify()).detach();
        Self {
            screen,
            sheets,
            asked: Vec::new(),
        }
    }

    fn resolve_paths(&mut self, rows: &[Reference], cx: &mut Context<Self>) {
        let paths: Vec<String> = rows
            .iter()
            .filter_map(|r| match r {
                Reference::Path { path, .. } => Some(path.clone()),
                Reference::Session { .. } => None,
            })
            .collect();
        if paths == self.asked {
            return;
        }
        self.asked = paths.clone();
        let screen = self.screen.clone();
        cx.defer(move |cx| {
            screen.update(cx, |screen, cx| screen.request_paths(paths, cx));
        });
    }
}

impl Render for ReferencesSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let shown = self.screen.read(cx).shown();
        let media = self.screen.read(cx).media.clone();
        let rows = shown.references;
        self.resolve_paths(&rows, cx);
        let state = shown.references_state;
        let status: Option<AnyElement> = match state {
            ReferencesState::Failed => Some(
                div()
                    .w_full()
                    .py(px(12.))
                    .flex()
                    .justify_center()
                    .text_style(text::HINT)
                    .text_color(p.destructive)
                    .child("Failed to load references")
                    .into_any_element(),
            ),
            ReferencesState::Loading if rows.is_empty() => Some(
                div()
                    .w_full()
                    .py(px(14.))
                    .flex()
                    .justify_center()
                    .child(fluid_ui::spinner::spinner(p.t300, 14.))
                    .into_any_element(),
            ),
            ReferencesState::Loaded if rows.is_empty() => Some(
                div()
                    .w_full()
                    .px(px(10.))
                    .py(px(12.))
                    .text_style(text::HINT)
                    .text_color(p.t300)
                    .child("No references yet")
                    .into_any_element(),
            ),
            _ => None,
        };
        let shown_rows = if state == ReferencesState::Failed {
            Vec::new()
        } else {
            rows
        };
        let screen = self.screen.downgrade();
        div()
            .flex()
            .flex_col()
            .child(counted_header(
                "References",
                shown_rows.len(),
                &self.sheets,
                cx,
            ))
            .child(
                div()
                    .id("references")
                    .max_h(px(460.))
                    .overflow_y_scroll()
                    .px(px(8.))
                    .pt(px(4.))
                    .pb(px(8.))
                    .flex()
                    .flex_col()
                    .children(status)
                    .children(shown_rows.iter().enumerate().map(|(n, reference)| {
                        row(n, reference, &screen, &self.sheets, media.as_ref(), cx)
                    })),
            )
    }
}

/// A related session (its short id, title, relation and state) or a referenced path.
fn row(
    n: usize,
    reference: &Reference,
    screen: &WeakEntity<SessionScreen>,
    sheets: &Entity<Sheets>,
    media: Option<&std::rc::Rc<super::media::SessionMedia>>,
    cx: &App,
) -> AnyElement {
    let p = cx.palette().clone();
    match reference {
        Reference::Session { session, relation } => {
            let glyph = if session.is_running {
                fluid_ui::spinner::spinner(p.t300, 13.).into_any_element()
            } else {
                icon("message-square", 14., p.t300).into_any_element()
            };
            let (screen, sheets, id) = (screen.clone(), sheets.clone(), session.id.clone());
            sheet_row(SharedString::from(format!("reference-{n}")), true, cx)
                .child(div().w(px(18.)).flex().justify_center().child(glyph))
                .child(
                    div()
                        .w(px(36.))
                        .flex_none()
                        .text_style(TextStyle::new(12.).mono())
                        .text_color(p.t300)
                        .child(session.short_id()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(p.fg)
                        .child(session.title.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_style(TextStyle::new(12.5))
                        .text_color(p.t300)
                        .child(format!(
                            "{}{}",
                            relation.label(),
                            session.suffix().unwrap_or_default()
                        )),
                )
                .on_click(move |_, window, cx| {
                    sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
                    screen
                        .update(cx, |screen, cx| screen.open_session(id.clone(), window, cx))
                        .ok();
                })
                .into_any_element()
        }
        Reference::Path {
            path,
            is_directory,
            relation,
        } => {
            let target = media.and_then(|m| m.path_target_of(path).map(|t| (t, m.clone())));
            sheet_row(
                SharedString::from(format!("reference-{n}")),
                target.is_some(),
                cx,
            )
            .when(target.is_none(), |row| row.opacity(0.6))
            .child(div().w(px(18.)).flex().justify_center().child(icon(
                if *is_directory { "folder" } else { "file-text" },
                14.,
                p.t300,
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(p.fg)
                    .child(path.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_style(TextStyle::new(12.5))
                    .text_color(p.t300)
                    .child(relation.label()),
            )
            .when_some(target, |row, (target, media)| {
                row.on_click(move |_, window, cx| media.open(target.clone(), window, cx))
            })
            .into_any_element()
        }
    }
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
