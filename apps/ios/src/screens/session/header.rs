//! The session header: Back, the title over its project's name, and one
//! capsule with the artifacts, the right panel and the rest (find, past
//! messages, rename, icon); and the find bar over the conversation.
use super::{find, relations, FindState, Row, SessionScreen};
use crate::screens::connecting::connecting_label;
use crate::screens::dock::{self, DockContext};
use crate::screens::sessions::sheets::SessionIconSheet;
use crate::services::conversation::{Relation, SessionConversation};
use crate::shell::Sheets;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::elevation::glass;
use crate::ui::floating_bar::{capsule_button, glass_capsule, glass_circle};
use crate::ui::menu::{self, MenuChoice};
use crate::ui::search_field::bare_input;
use crate::ui::{icon, sheet_header, Action};
use gpui::{
    div, prelude::*, px, AnyElement, AnyView, App, ClickEvent, Context, Entity, IntoElement,
    ListOffset, WeakEntity, Window,
};

/// The bar's height; the conversation scrolls under it.
pub const HEIGHT: f32 = crate::ui::floating_bar::HEIGHT;

fn location_status(location: Option<&str>, running: bool, on_hold: bool) -> Option<String> {
    if on_hold {
        return Some("Cloud · Result on hold".into());
    }
    let name = location?;
    Some(if running {
        format!("{name} · Running")
    } else {
        name.to_owned()
    })
}

impl SessionScreen {
    /// The bar floating over the conversation.
    pub(super) fn header(
        &mut self,
        shown: &SessionConversation,
        back: Action,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let title = shown
            .facts
            .as_ref()
            .map(|f| f.title.clone())
            .unwrap_or_default();
        let project = self.project_id(cx);
        let title_area = match &self.title_edit {
            Some((field, _)) => div()
                .flex_1()
                .min_w_0()
                .py(px(4.))
                .border_b_1()
                .border_color(p.primary)
                .text_style(crate::ui::text::NAV_TITLE)
                .text_color(p.fg)
                .child(field.clone()),
            None => div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(1.))
                .child(
                    title_line(title)
                        .text_style(TextStyle::new(15.5).weight(650.).line_height(1.2))
                        .text_color(p.fg),
                )
                .child(self.origin_line(shown, cx)),
        };
        let panel = self
            .panels
            .clone()
            .filter(|_| !self.is_scratch(cx))
            .zip(project);
        let session = self.session_id.clone();
        div()
            .id("session-header")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .block_mouse_except_scroll()
            .h(px(HEIGHT))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .child(
                glass_circle("session-back", "chevron-left-sw2_2", 22., cx)
                    .on_click(move |_, window, cx| back(window, cx)),
            )
            .child(title_area)
            .child(
                glass_capsule(cx)
                    .child(
                        capsule_button("session-artifacts", "file-text", cx)
                            .on_click(cx.listener(|this, _, _, cx| this.show_artifacts(cx))),
                    )
                    .when_some(panel, |capsule, (panels, project)| {
                        capsule.child(
                            capsule_button("open-right-panel", "panel-right", cx).on_click(
                                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                                    dock::present(
                                        &panels,
                                        DockContext::new(
                                            project.clone(),
                                            Some(session.clone()),
                                            None,
                                        ),
                                        cx,
                                    )
                                },
                            ),
                        )
                    })
                    .child(
                        capsule_button("session-more", "ellipsis", cx)
                            .on_click(cx.listener(|this, _, _, cx| this.show_more(cx))),
                    ),
            )
            .into_any_element()
    }

    /// Under the title: `Connecting…` while the desktop does not answer, the
    /// session this one continues or was delegated by, else the project.
    fn origin_line(&self, shown: &SessionConversation, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.palette().clone();
        let small = TextStyle::new(12.).line_height(1.2);
        if self.is_offline(cx) {
            return connecting_label(small, 11., 4., p.t300).into_any_element();
        }
        if let Some(status) = location_status(
            self.memory.location.as_deref(),
            shown.is_running(),
            self.cloud_result.on_hold(),
        ) {
            // Keep the status visible on narrow screens, even with a long project name.
            return div()
                .max_w_full()
                .flex()
                .items_center()
                .text_style(small)
                .text_color(p.t300)
                .when_some(self.project_name(cx), |line, project| {
                    line.child(title_line(format!("{project} · ")).min_w_0())
                })
                .child(title_line(status).flex_none())
                .into_any_element();
        }
        let Some((relation, source)) = self
            .continued_from(shown, cx)
            .map(|source| (Relation::ContinuedFrom, source))
            .or_else(|| Some((Relation::DelegatedFrom, self.delegated_from()?)))
        else {
            return div()
                .max_w_full()
                .children(self.project_name(cx).map(title_line))
                .text_style(small)
                .text_color(p.t300)
                .into_any_element();
        };
        let point = shown.continuation.as_ref().map(|origin| &origin.point);
        let run = point
            .filter(|_| relation == Relation::ContinuedFrom)
            .and_then(|point| Some(point.fork.as_ref()?.run_id.clone()));
        div()
            .id("session-origin")
            .max_w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(3.))
            .text_style(small)
            .text_color(crate::ui::glyphs::relation_color(relation, &p))
            .active(|s| s.opacity(0.6))
            .child(relations::mark(relation, 11., cx))
            .child(relations::ellipsis(source.title))
            .when_some(source.id, |line, id| {
                line.on_click(cx.listener(move |this, _, window, cx| {
                    this.open_session_at(id.clone(), run.clone(), window, cx)
                }))
            })
            .into_any_element()
    }

    fn delegated_from(&self) -> Option<Source> {
        let delegator = relations::with(&self.relatives, Relation::DelegatedFrom).next()?;
        Some(Source {
            id: Some(delegator.id.clone()),
            title: delegator.title.clone(),
        })
    }

    /// The session this one continues, by its live title once it is known.
    fn continued_from(&self, shown: &SessionConversation, cx: &App) -> Option<Source> {
        if let Some(source) = relations::with(&self.relatives, Relation::ContinuedFrom).next() {
            return Some(Source {
                id: Some(source.id.clone()),
                title: source.title.clone(),
            });
        }
        let point = shown.continuation.as_ref().map(|origin| &origin.point);
        let recorded = point.and_then(|point| point.source_title.clone());
        let title = recorded.or_else(|| self.summary(cx)?.forked_from_title)?;
        Some(Source {
            id: point.map(|point| point.source_session_id.clone()),
            title,
        })
    }

    /// The session's title as this screen or the session list knows it.
    pub(super) fn session_title(&self, cx: &App) -> String {
        match &self.streamed.facts {
            Some(facts) => facts.title.clone(),
            None => self
                .summary(cx)
                .map(|s| s.display_title().to_owned())
                .unwrap_or_default(),
        }
    }

    pub(super) fn project_name(&self, cx: &App) -> Option<String> {
        let project = self.project_id(cx)?;
        self.workspace.upgrade()?.read(cx).project_name(&project)
    }

    fn show_more(&mut self, cx: &mut Context<Self>) {
        let sheets = self.shell.sheets.clone();
        let screen = cx.entity().downgrade();
        let has_messages = self.message_nav(cx).is_some();
        let has_references = self.offers_references();
        let view: AnyView = cx
            .new(|_| ConversationMenu {
                screen,
                sheets: sheets.clone(),
                has_messages,
                has_references,
            })
            .into();
        sheets.update(cx, |sheets, cx| sheets.present(view, false, cx));
    }

    fn change_icon(&mut self, cx: &mut Context<Self>) {
        let view = SessionIconSheet::view(self.workspace.clone(), self.session_id.clone(), cx);
        self.shell
            .sheets
            .clone()
            .update(cx, |sheets, cx| sheets.present(view, false, cx));
    }

    fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self
            .streamed
            .facts
            .as_ref()
            .map(|f| f.title.clone())
            .unwrap_or_default();
        self.begin_title_edit(title, window, cx);
    }

    pub(super) fn begin_title_edit(
        &mut self,
        current: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let field = bare_input("", cx);
        field.update(cx, |field, cx| field.set_content(current, cx));
        let this = cx.entity().downgrade();
        field.update(cx, |field, _| {
            field.set_on_submit(move |_, _, cx| {
                this.update(cx, |this, cx| this.commit_title(cx)).ok();
            })
        });
        let focus = field.read(cx).focus_handle();
        window.focus(&focus, cx);
        window.request_virtual_keyboard();
        let blur = cx.on_blur(&focus, window, |this, _, cx| this.commit_title(cx));
        self.title_edit = Some((field, blur));
        cx.notify();
    }

    /// Ends the title edit: an empty or unchanged title cancels; another is saved.
    pub(super) fn commit_title(&mut self, cx: &mut Context<Self>) {
        let Some((field, _)) = self.title_edit.take() else {
            return;
        };
        cx.notify();
        let value = field.read(cx).content().trim().to_owned();
        let current = self.streamed.facts.as_ref().map(|f| f.title.clone());
        if value.is_empty() || Some(&value) == current.as_ref() {
            return;
        }
        if let Some(facts) = &mut std::rc::Rc::make_mut(&mut self.streamed).facts {
            facts.title = value.clone();
        }
        let call = self.service.rename(&self.session_id, &value);
        let task = cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.toast("Failed to rename session", Some(error.message), cx);
                }
                if let Some(feed) = &this.feed {
                    feed.reload_facts();
                }
            })
            .ok();
        });
        self._tasks.push(task);
    }

    pub(super) fn toggle_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            cx.notify();
            return;
        }
        let input = bare_input("Find in conversation...", cx);
        cx.observe(&input, |this, _, cx| {
            if let Some(find) = &mut this.find {
                let query = find.input.read(cx).content().to_owned();
                if this.find_query.as_deref() != Some(query.as_str()) {
                    this.find_query = Some(query);
                    find.index = 0;
                    this.reveal_match(cx);
                }
            }
            cx.notify();
        })
        .detach();
        let this = cx.entity().downgrade();
        input.update(cx, |input, _| {
            input.set_on_submit(move |_, _, cx| {
                this.update(cx, |this, cx| this.step_find(1, cx)).ok();
            })
        });
        let focus = input.read(cx).focus_handle();
        window.focus(&focus, cx);
        window.request_virtual_keyboard();
        self.find_query = Some(String::new());
        self.find = Some(FindState { input, index: 0 });
        cx.notify();
    }

    pub(super) fn step_find(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(state) = &self.find else {
            return;
        };
        let query = state.input.read(cx).content().to_owned();
        let total = self.find_matches(&query).len();
        if let Some(state) = &mut self.find {
            state.index = find::step(state.index, delta, total);
        }
        self.reveal_match(cx);
        cx.notify();
    }

    /// Brings the current match to the middle of the screen, at once (the next
    /// key would interrupt an animation).
    pub(super) fn reveal_match(&mut self, cx: &mut Context<Self>) {
        let Some(state) = &self.find else {
            return;
        };
        self.reveal_pending = true;
        let query = state.input.read(cx).content().to_owned();
        let matches = self.find_matches(&query);
        let Some(active) = matches.get(state.index.min(matches.len().saturating_sub(1))) else {
            self.reveal_pending = false;
            return;
        };
        let active = active.clone();
        let Some(row) = self
            .rows
            .iter()
            .position(|r| r.key() == active.entry_id)
            .or_else(|| self.unfold_steps_holding(&active.entry_id))
        else {
            return;
        };
        let viewport = self.list.viewport_bounds().size.height;
        let measured = self
            .list
            .measured_heights(row..row + 1)
            .first()
            .copied()
            .flatten();
        let height = measured.unwrap_or(px(0.));
        let share = self
            .entry(&active.entry_id)
            .map(|e| find::position_in_entry(&query, &e.kind, active.local_index))
            .unwrap_or(0.);
        let offset = (height * share - viewport / 2.).max(px(0.));
        // Placed again once the list has laid the row out.
        self.reveal_pending = measured.is_none() || viewport <= px(0.);
        if self.reveal_pending {
            cx.notify();
        }
        self.list.pause_following_tail();
        self.list.scroll_to(ListOffset {
            item_ix: row,
            offset_in_item: offset,
        });
    }

    /// Opens the timeline a finished turn folded `entry_id` into, the way the
    /// reader would to see it, and returns its row.
    fn unfold_steps_holding(&mut self, entry_id: &str) -> Option<usize> {
        let (row, id) = self.rows.iter().enumerate().find_map(|(row, r)| match r {
            Row::Steps { steps, .. } if steps.entries.iter().any(|e| e.id == entry_id) => {
                Some((row, steps.id.clone()))
            }
            _ => None,
        })?;
        if self.memory.steps_open.insert(id, true) != Some(true) {
            self.list.remeasure_items(row..row + 1);
        }
        Some(row)
    }

    /// `.findbar` (conversation-find-bar.tsx).
    pub(super) fn find_bar(
        &mut self,
        _: &SessionConversation,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.find.as_ref()?;
        let p = cx.palette().clone();
        let query = state.input.read(cx).content().to_owned();
        let total = self.find_matches(&query).len();
        let counter = (!query.trim().is_empty()).then(|| find::counter(state.index, total));
        let button = |id: &'static str, glyph: &'static str| {
            div()
                .id(id)
                .w(px(36.))
                .h(px(44.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .active(|s| s.bg(p.pressed))
                .child(icon(glyph, 16., p.t200))
        };
        Some(
            glass(div(), cx)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.))
                .pl(px(12.))
                .pr(px(4.))
                .py(px(3.))
                .rounded(px(22.))
                .child(icon("search", 15., p.t300))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(36.))
                        .flex()
                        .items_center()
                        .text_style(TextStyle::new(15.))
                        .text_color(p.fg)
                        .child(state.input.clone()),
                )
                .children(counter.map(|counter| {
                    div()
                        .px(px(4.))
                        .text_style(TextStyle::new(12.5))
                        .text_color(p.t300)
                        .child(counter)
                }))
                .child(
                    button("find-previous", "arrow-up")
                        .on_click(cx.listener(|this, _, _, cx| this.step_find(-1, cx))),
                )
                .child(
                    button("find-next", "arrow-down")
                        .on_click(cx.listener(|this, _, _, cx| this.step_find(1, cx))),
                )
                .child(
                    button("find-close", "x")
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_find(window, cx))),
                )
                .into_any_element(),
        )
    }
}

/// The session this one came from; no id until the desktop named it.
struct Source {
    id: Option<String>,
    title: String,
}

/// One line of the title area, cut with an ellipsis.
fn title_line(text: String) -> gpui::Div {
    div()
        .max_w_full()
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis()
        .child(text)
}

/// What the header's "…" offers.
struct ConversationMenu {
    screen: WeakEntity<SessionScreen>,
    sheets: Entity<Sheets>,
    has_messages: bool,
    has_references: bool,
}

impl ConversationMenu {
    fn choice(
        &self,
        id: &'static str,
        title: &'static str,
        glyph: &'static str,
        act: fn(&mut SessionScreen, &mut Window, &mut Context<SessionScreen>),
    ) -> AnyElement {
        let (screen, sheets) = (self.screen.clone(), self.sheets.clone());
        MenuChoice::new(id, title)
            .icon(glyph)
            .on_click(move |_, window, cx| {
                sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
                screen.update(cx, |screen, cx| act(screen, window, cx)).ok();
            })
            .into_any_element()
    }
}

impl Render for ConversationMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = cx.listener(|this, _, _, cx| this.sheets.update(cx, |s, cx| s.dismiss(cx)));
        let find = self.choice(
            "more-find",
            "Find in conversation",
            "search",
            SessionScreen::toggle_find,
        );
        let messages = self.has_messages.then(|| {
            self.choice("more-messages", "Past messages", "list", |screen, _, cx| {
                screen.show_message_nav(cx)
            })
        });
        let references = self.has_references.then(|| {
            self.choice("more-references", "References", "link", |screen, _, cx| {
                screen.show_references(cx)
            })
        });
        let rename = self.choice("more-rename", "Rename", "pencil", SessionScreen::rename);
        let change_icon = self.choice("more-icon", "Change icon", "image", |screen, _, cx| {
            screen.change_icon(cx)
        });
        div()
            .line_height(gpui::relative(menu::NATURAL_LINE_HEIGHT))
            .flex()
            .flex_col()
            .child(sheet_header("Conversation", close, cx))
            .child(menu::menu(
                [find]
                    .into_iter()
                    .chain(messages)
                    .chain(references)
                    .chain([rename, change_icon]),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_names_the_target_and_prioritizes_a_hold_over_running() {
        assert_eq!(location_status(None, false, false), None);
        assert_eq!(
            location_status(Some("Cloud"), true, false).as_deref(),
            Some("Cloud · Running")
        );
        assert_eq!(
            location_status(Some("dev-ubuntu"), false, false).as_deref(),
            Some("dev-ubuntu")
        );
        assert_eq!(
            location_status(None, true, true).as_deref(),
            Some("Cloud · Result on hold")
        );
    }
}
