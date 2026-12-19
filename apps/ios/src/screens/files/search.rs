//! The dock's Search files panel (search-panel.tsx): full-text search over the
//! project's main checkout with the content grammar, the operator list and
//! history while the field is empty, and `path:` / `file:` completion.
use crate::screens::dock::{sheet_hint, DockContext, Panels, SearchState};
use crate::services::checkout::CheckoutScope;
use crate::services::files::{
    file_name, natural_order, search_input, FileSearchHit, FileSearchResults, FileSearchSort,
};
use crate::shell::FileLocation;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::elevation::raised_shadow;
use crate::ui::search_field::{bare_input, search_field};
use crate::ui::text_input::TextInput;
use crate::ui::{icon, text};
use gpui::{
    div, prelude::*, px, rgba, App, Context, Entity, HighlightStyle, Hsla, IntoElement,
    SharedString, StyledText, Task, Window,
};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
enum Outcome {
    Idle,
    Loading,
    Failed(String),
    Loaded(FileSearchResults, Vec<String>),
}

pub struct SearchPanel {
    panels: Rc<Panels>,
    context: DockContext,
    input: Entity<TextInput>,
    outcome: Outcome,
    suggestions: Vec<String>,
    sort_open: bool,
    /// The query, case and sort the results are for.
    searched: Option<(String, bool, FileSearchSort)>,
    search: Option<Task<()>>,
    suggest: Option<Task<()>>,
    suggested_for: Option<search_input::TrailingOperator>,
}

impl SearchPanel {
    pub fn new(panels: Rc<Panels>, context: DockContext, cx: &mut Context<Self>) -> Self {
        let input = bare_input("Search…", cx);
        let query = panels.memory.read(cx).search(&context.project_id).query;
        input.update(cx, |input, cx| {
            input.set_content(query, cx);
        });
        let memory = panels.memory.clone();
        input.update(cx, |input, _| {
            let memory = memory.clone();
            input.set_on_submit(move |query, _, cx| {
                let query = query.to_owned();
                memory.update(cx, |memory, cx| {
                    memory.remember(&query);
                    cx.notify();
                });
            });
        });
        cx.observe(&input, |this, _, cx| this.query_changed(cx))
            .detach();
        cx.observe(&panels.memory, |this, _, cx| this.query_changed(cx))
            .detach();
        let mut panel = Self {
            panels,
            context,
            input,
            outcome: Outcome::Idle,
            suggestions: Vec::new(),
            sort_open: false,
            searched: None,
            search: None,
            suggest: None,
            suggested_for: None,
        };
        panel.query_changed(cx);
        panel
    }

    fn state(&self, cx: &App) -> SearchState {
        self.panels.memory.read(cx).search(&self.context.project_id)
    }

    fn update_state(&self, cx: &mut App, change: impl FnOnce(&mut SearchState)) {
        let project = self.context.project_id.clone();
        self.panels.memory.update(cx, |memory, cx| {
            memory.update_search(&project, change);
            cx.notify();
        });
    }

    fn set_query(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_content(query, cx));
        let focus = self.input.read(cx).focus_handle();
        window.focus(&focus, cx);
        window.request_virtual_keyboard();
    }

    /// Mirrors the field into the dock's memory, then searches (after 200 ms)
    /// and completes `path:` / `file:` when they changed.
    fn query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).content().to_owned();
        if self.state(cx).query != query {
            let typed = query.clone();
            self.update_state(cx, move |s| s.query = typed);
        }
        let state = self.state(cx);
        let key = (state.query.clone(), state.match_case, state.sort);
        if self.searched.as_ref() != Some(&key) {
            self.searched = Some(key);
            self.run_search(state.clone(), cx);
        }
        let trailing = search_input::trailing_operator(&state.query);
        if trailing != self.suggested_for {
            self.suggested_for = trailing.clone();
            self.run_suggest(trailing, cx);
        }
        cx.notify();
    }

    fn run_search(&mut self, state: SearchState, cx: &mut Context<Self>) {
        if state.query.trim().is_empty() {
            self.outcome = Outcome::Idle;
            self.search = None;
            return;
        }
        let (panels, project) = (self.panels.clone(), self.context.project_id.clone());
        let delay = cx.background_executor().timer(Duration::from_millis(200));
        self.search = Some(cx.spawn(async move |this, cx| {
            delay.await;
            if this
                .update(cx, |this, cx| {
                    this.outcome = Outcome::Loading;
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
            let found = panels
                .files
                .search_content(
                    &project,
                    &state.query,
                    state.match_case,
                    state.sort,
                    search_input::RESULT_LIMIT,
                )
                .await;
            this.update(cx, |this, cx| {
                this.outcome = match found {
                    Ok(found) => {
                        this.update_state(cx, |s| s.collapsed.clear());
                        Outcome::Loaded(found, search_input::plain_needles(&state.query))
                    }
                    Err(error) => Outcome::Failed(if error.message.is_empty() {
                        "Search failed".into()
                    } else {
                        error.message
                    }),
                };
                cx.notify();
            })
            .ok();
        }));
    }

    fn run_suggest(
        &mut self,
        trailing: Option<search_input::TrailingOperator>,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = trailing else {
            self.suggestions.clear();
            self.suggest = None;
            return;
        };
        let (panels, project) = (self.panels.clone(), self.context.project_id.clone());
        let delay = cx.background_executor().timer(Duration::from_millis(120));
        self.suggest = Some(cx.spawn(async move |this, cx| {
            let field = active.field;
            let suggestions = if active.partial.is_empty() {
                // Top-level entries of the checkout.
                let mut top: Vec<_> = panels
                    .files
                    .entries(&CheckoutScope::Project(project))
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|e| {
                        !e.path.contains('/')
                            && (field == search_input::Field::Path || !e.is_directory)
                    })
                    .collect();
                top.sort_by(|a, b| {
                    b.is_directory
                        .cmp(&a.is_directory)
                        .then_with(|| natural_order(&a.path, &b.path))
                });
                top.into_iter()
                    .take(search_input::SUGGESTION_LIMIT)
                    .map(|e| match field {
                        search_input::Field::File => e.name().to_owned(),
                        search_input::Field::Path => e.path,
                    })
                    .collect()
            } else {
                delay.await;
                let hits = panels
                    .files
                    .search_names(&project, &active.partial, 60)
                    .await
                    .unwrap_or_default();
                let pairs: Vec<(String, bool)> =
                    hits.into_iter().map(|h| (h.path, h.is_file)).collect();
                search_input::suggestions(field, &active.partial, &pairs)
            };
            this.update(cx, |this, cx| {
                this.suggestions = suggestions;
                cx.notify();
            })
            .ok();
        }));
    }

    fn open(
        &mut self,
        path: String,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = self.state(cx).query;
        self.panels
            .memory
            .update(cx, |memory, _| memory.remember(&query));
        self.panels.open_file(
            FileLocation {
                project_id: self.context.project_id.clone(),
                session_id: self.context.session_id.clone(),
                path,
                line,
            },
            window,
            cx,
        );
    }

    fn field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let match_case = self.state(cx).match_case;
        let toggle = div()
            .id("match-case")
            .size(px(36.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .when(match_case, |b| b.bg(rgba(0x0C6CBE33)))
            .child(icon(
                "case-sensitive",
                16.,
                if match_case { p.fg } else { p.t300 },
            ))
            .on_click(cx.listener(|this, _, _, cx| {
                this.update_state(cx, |s| s.match_case = !s.match_case);
            }));
        div().px(px(10.)).pt(px(8.)).child(search_field(
            &self.input,
            15.,
            Some(toggle.into_any_element()),
            window,
            cx,
        ))
    }

    /// `.sopts`: the operator list and the history, while the field is focused and empty.
    fn options(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let history = self.panels.memory.read(cx).history().to_vec();
        let mut card = popover(cx).child(
            div()
                .px(px(8.))
                .pb(px(6.))
                .text_style(TextStyle::new(12.5).weight(500.))
                .text_color(p.fg)
                .child("Search options"),
        );
        for (index, option) in search_input::OPTIONS.iter().enumerate() {
            let row = div()
                .id(("search-option", index))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .min_h(px(44.))
                .rounded(px(4.))
                .text_style(TextStyle::new(12.5))
                .text_color(p.t300)
                .child(code_chip(option.token, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(option.description),
                );
            card = card.child(match option.insert {
                Some(token) => row
                    .active(|s| s.bg(p.pressed))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let query = search_input::insert(token, &this.state(cx).query);
                        this.set_query(query, window, cx);
                    }))
                    .into_any_element(),
                None => row.into_any_element(),
            });
        }
        if !history.is_empty() {
            card = card.child(div().mt(px(6.)).h(px(1.)).bg(p.border)).child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .pl(px(8.))
                    .pt(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .text_style(TextStyle::new(12.5).weight(500.))
                            .text_color(p.fg)
                            .child("History"),
                    )
                    .child(
                        div()
                            .id("clear-history")
                            .w(px(44.))
                            .h(px(32.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("x", 13., p.t300))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.panels.memory.update(cx, |memory, cx| {
                                    memory.clear_history();
                                    cx.notify();
                                })
                            })),
                    ),
            );
            for (index, entry) in history.into_iter().enumerate() {
                let chosen = entry.clone();
                card = card.child(
                    div()
                        .id(("history", index))
                        .px(px(8.))
                        .min_h(px(44.))
                        .flex()
                        .items_center()
                        .rounded(px(4.))
                        .text_style(TextStyle::new(11.5).mono())
                        .text_color(p.t300)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .active(|s| s.bg(p.pressed))
                        .child(entry)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.set_query(chosen.clone(), window, cx)
                        })),
                );
            }
        }
        div()
            .id("search-options")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(10.))
            .pt(px(4.))
            .pb(px(12.))
            .child(card)
    }

    fn suggestion_list(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let mut card = popover(cx);
        for (index, value) in self.suggestions.clone().into_iter().enumerate() {
            let chosen = value.clone();
            card = card.child(
                div()
                    .id(("suggestion", index))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .min_h(px(44.))
                    .rounded(px(4.))
                    .text_style(TextStyle::new(12.5))
                    .text_color(p.t300)
                    .active(|s| s.bg(p.pressed))
                    .child(div().opacity(0.5).child(icon("file-text", 14., p.t300)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(value),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let query = this.state(cx).query;
                        if let Some(active) = search_input::trailing_operator(&query) {
                            let completed = search_input::complete(&query, &active, &chosen);
                            this.set_query(completed, window, cx);
                        }
                    })),
            );
        }
        div()
            .id("search-suggestions")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(10.))
            .pt(px(4.))
            .child(card)
    }

    fn results(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let p = cx.palette().clone();
        match self.outcome.clone() {
            Outcome::Idle => sheet_hint("Type to search.", cx).into_any_element(),
            Outcome::Loading => div()
                .flex()
                .flex_row()
                .justify_center()
                .items_center()
                .gap(px(6.))
                .py(px(14.))
                .text_style(TextStyle::new(13.))
                .text_color(p.t300)
                .child(fluid_ui::spinner::spinner(p.t300, 12.))
                .child("Searching…")
                .into_any_element(),
            Outcome::Failed(message) => div()
                .px(px(16.))
                .py(px(14.))
                .text_center()
                .text_style(TextStyle::new(13.))
                .text_color(gpui::rgb(0xEF4444))
                .child(message)
                .into_any_element(),
            Outcome::Loaded(found, _) if found.hits.is_empty() => {
                sheet_hint("No matches found.", cx).into_any_element()
            }
            Outcome::Loaded(found, needles) => {
                let state = self.state(cx);
                let mut list = div()
                    .id("search-results")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(px(12.))
                    .flex()
                    .flex_col();
                for (index, hit) in found.hits.iter().enumerate() {
                    if hit.lines.is_empty() {
                        list = list.child(self.name_row(index, hit, &needles, cx));
                    } else {
                        let collapsed = state.collapsed.contains(&hit.path);
                        list = list.child(self.group(index, hit, collapsed, cx));
                    }
                }
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(self.summary(&found, &state, cx))
                    .when(self.sort_open, |c| c.child(self.sort_list(&state, cx)))
                    .child(list)
                    .into_any_element()
            }
        }
    }

    /// `.ssum`: totals, Expand/Collapse all, and the sort order.
    fn summary(
        &mut self,
        found: &FileSearchResults,
        state: &SearchState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = cx.palette().clone();
        let groups: Vec<String> = found
            .hits
            .iter()
            .filter(|h| !h.lines.is_empty())
            .map(|h| h.path.clone())
            .collect();
        let all_open = state.collapsed.is_empty();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .pt(px(10.))
            .pb(px(4.))
            .text_style(TextStyle::new(12.5))
            .text_color(p.t300)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(search_input::summary(
                        found.total_files,
                        found.total_line_matches,
                        found.hits.len(),
                        found.truncated,
                    )),
            )
            .when(!groups.is_empty(), |row| {
                row.child(
                    div()
                        .id("toggle-groups")
                        .px(px(6.))
                        .h(px(44.))
                        .flex()
                        .items_center()
                        .child(if all_open {
                            "Collapse all"
                        } else {
                            "Expand all"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let groups = groups.clone();
                            this.update_state(cx, move |s| {
                                s.collapsed = if s.collapsed.is_empty() {
                                    groups.into_iter().collect()
                                } else {
                                    Default::default()
                                }
                            });
                        })),
                )
            })
            .child(
                div()
                    .id("sort-order")
                    .px(px(6.))
                    .h(px(44.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .child(icon("arrow-down-up", 12., p.t300))
                    .child(state.sort.label())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sort_open = !this.sort_open;
                        cx.notify();
                    })),
            )
    }

    fn sort_list(&mut self, state: &SearchState, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let mut card = popover(cx);
        for sort in FileSearchSort::ALL {
            card = card.child(
                div()
                    .id(SharedString::from(format!("sort-{}", sort.wire())))
                    .flex()
                    .flex_row()
                    .items_center()
                    .px(px(8.))
                    .min_h(px(44.))
                    .rounded(px(4.))
                    .text_style(TextStyle::new(12.5))
                    .text_color(p.fg)
                    .active(|s| s.bg(p.pressed))
                    .child(div().flex_1().child(sort.label()))
                    .when(state.sort == sort, |r| r.child(icon("check", 14., p.fg)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.update_state(cx, |s| s.sort = sort);
                        this.sort_open = false;
                        cx.notify();
                    })),
            );
        }
        div().px(px(10.)).child(card)
    }

    /// `.sgrp` and its `.sline` rows.
    fn group(
        &mut self,
        index: usize,
        hit: &FileSearchHit,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = cx.palette().clone();
        let path = hit.path.clone();
        let toggled = path.clone();
        let mut badge = p.fg;
        badge.a = 0.1;
        let header = div()
            .id(("search-group", index))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .min_h(px(44.))
            .text_color(p.t300)
            .active(|s| s.bg(p.pressed))
            .child(div().opacity(0.6).child(icon(
                if collapsed {
                    "chevron-right"
                } else {
                    "chevron-down"
                },
                14.,
                p.t300,
            )))
            .child(crate::ui::file_type_icons::render(&path, 14., p.fg, p.t300))
            .child(
                div()
                    .flex_none()
                    .text_style(TextStyle::new(13.5).weight(500.))
                    .text_color(p.fg)
                    .whitespace_nowrap()
                    .child(file_name(&path).to_owned()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_style(TextStyle::new(11.5))
                    .child(path.clone()),
            )
            .child(
                div()
                    .px(px(6.))
                    .rounded_full()
                    .bg(badge)
                    .text_style(TextStyle::new(11.5))
                    .child(hit.lines.len().to_string()),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let path = toggled.clone();
                this.update_state(cx, move |s| {
                    if !s.collapsed.remove(&path) {
                        s.collapsed.insert(path);
                    }
                });
            }));
        let mut group = div().flex().flex_col().child(header);
        if !collapsed {
            for (line_index, line) in hit.lines.iter().enumerate() {
                let (opened, number) = (path.clone(), line.line_number);
                group = group.child(
                    div()
                        .id(SharedString::from(format!("line-{index}-{line_index}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .pl(px(40.))
                        .pr(px(14.))
                        .py(px(6.))
                        .min_h(px(44.))
                        .active(|s| s.bg(p.pressed))
                        .child(
                            div()
                                .w(px(30.))
                                .flex()
                                .justify_end()
                                .text_style(TextStyle::new(11.5))
                                .text_color(p.t300)
                                .child(line.line_number.to_string()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_style(TextStyle::new(12.).mono())
                                .text_color(p.t300)
                                .child(highlighted(&line.text, &line.ranges, p.fg)),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open(opened.clone(), u32::try_from(number).ok(), window, cx)
                        })),
                );
            }
        }
        group
    }

    /// A file matched by name only: icon, highlighted name and path.
    fn name_row(
        &mut self,
        index: usize,
        hit: &FileSearchHit,
        needles: &[String],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = cx.palette().clone();
        let path = hit.path.clone();
        let name = file_name(&path).to_owned();
        let name_ranges = search_input::needle_ranges(&name, needles);
        let path_ranges = search_input::needle_ranges(&path, needles);
        let opened = path.clone();
        div()
            .id(("search-name", index))
            .flex()
            .flex_row()
            .items_start()
            .gap(px(8.))
            .px(px(14.))
            .py(px(6.))
            .min_h(px(44.))
            .active(|s| s.bg(p.pressed))
            .child(
                div()
                    .pt(px(2.))
                    .opacity(0.6)
                    .child(icon("file-text", 14., p.t300)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_style(TextStyle::new(13.5))
                            .text_color(p.fg)
                            .child(highlighted(&name, &name_ranges, p.fg)),
                    )
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_style(TextStyle::new(11.5))
                            .text_color(p.t300)
                            .child(highlighted(&path, &path_ranges, p.fg)),
                    ),
            )
            .on_click(
                cx.listener(move |this, _, window, cx| this.open(opened.clone(), None, window, cx)),
            )
    }
}

impl Render for SearchPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.input.read(cx).focus_handle().is_focused(window);
        let query = self.state(cx).query;
        let trailing = focused
            .then(|| search_input::trailing_operator(&query))
            .flatten();
        let body = if trailing.is_some() && !self.suggestions.is_empty() {
            self.suggestion_list(cx).into_any_element()
        } else if focused && query.trim().is_empty() {
            self.options(cx).into_any_element()
        } else {
            self.results(cx)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.field(window, cx))
            .child(body)
    }
}

/// The raised card the options, completions and sort list sit on.
fn popover(cx: &App) -> gpui::Div {
    let p = cx.palette();
    div()
        .flex()
        .flex_col()
        .px(px(4.))
        .py(px(8.))
        .rounded(px(6.))
        .border_1()
        .border_color(p.border)
        .bg(p.bg)
        .shadow(raised_shadow(cx))
}

/// `code` in the options list.
fn code_chip(token: &'static str, cx: &App) -> impl IntoElement {
    let p = cx.palette();
    let mut fill = p.fg;
    fill.a = 0.1;
    div()
        .px(px(4.))
        .rounded(px(4.))
        .bg(fill)
        .text_style(text::MONO.weight(400.))
        .text_size(px(11.5))
        .text_color(p.fg)
        .child(token)
}

/// Text with `mark.hl` ranges: a primary tint behind the match, foreground text.
fn highlighted(text: &str, ranges: &[Range<usize>], foreground: Hsla) -> StyledText {
    let mark: Hsla = rgba(0x0C6CBE40).into();
    let highlights: Vec<(Range<usize>, HighlightStyle)> = ranges
        .iter()
        .filter(|r| {
            r.end <= text.len() && text.is_char_boundary(r.start) && text.is_char_boundary(r.end)
        })
        .map(|r| {
            (
                r.clone(),
                HighlightStyle {
                    color: Some(foreground),
                    background_color: Some(mark),
                    ..Default::default()
                },
            )
        })
        .collect();
    StyledText::new(SharedString::from(text.to_owned())).with_highlights(highlights)
}
