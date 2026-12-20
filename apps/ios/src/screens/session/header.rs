//! The session header: Back, the title (tap to rename), Find in conversation
//! and the right panel; and the find bar over the conversation.
use super::{find, FindState, SessionScreen};
use crate::screens::dock::{self, DockContext};
use crate::screens::sessions::layout::session_icon;
use crate::screens::sessions::sheets::SessionIconSheet;
use crate::services::conversation::SessionConversation;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::search_field::bare_input;
use crate::ui::{glyphs, icon, Action};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Context, IntoElement, ListOffset,
    SharedString, Window,
};

impl SessionScreen {
    /// The 48pt header: the blue Back, the session icon & title, Find, and the right panel.
    pub(super) fn header(
        &mut self,
        shown: &SessionConversation,
        back: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let title = shown
            .facts
            .as_ref()
            .map(|f| f.title.clone())
            .unwrap_or_default();
        let current_icon = self
            .summary(cx)
            .and_then(|s| s.icon)
            .unwrap_or_else(|| "chat".to_owned());
        let icon_name = session_icon(Some(current_icon.as_str())).to_owned();
        let title_area = match &self.title_edit {
            Some((field, _)) => div()
                .flex_1()
                .min_w_0()
                .py(px(4.))
                .border_b_1()
                .border_color(p.primary)
                .text_style(crate::ui::text::NAV_TITLE)
                .text_color(p.fg)
                .child(field.clone())
                .into_any_element(),
            None => div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(2.))
                .child(
                    div()
                        .id("session-icon-picker")
                        .size(px(34.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .active(|s| s.bg(p.pressed))
                        .child(glyphs::session_icon(&icon_name, 16.5, p.t300))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let sheets = this.shell.sheets.clone();
                            let view = SessionIconSheet::view(
                                this.workspace.clone(),
                                this.session_id.clone(),
                                cx,
                            );
                            sheets.update(cx, |sheets, cx| sheets.present(view, false, cx));
                        })),
                )
                .child(
                    div()
                        .id("session-title")
                        .min_w_0()
                        .min_h(px(44.))
                        .px(px(4.))
                        .flex()
                        .items_center()
                        .text_style(crate::ui::text::NAV_TITLE)
                        .text_color(p.fg)
                        .child(
                            div()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(title.clone()),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.begin_title_edit(title.clone(), window, cx)
                        })),
                )
                .into_any_element(),
        };
        let panel = self.panels.clone().filter(|_| !self.is_scratch(cx));
        let project = self.project_id(cx);
        let session = self.session_id.clone();
        let _ = window;
        div()
            .relative()
            .w_full()
            .h(px(48.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .px(px(4.))
            .child(
                div()
                    .id("session-back")
                    .size(px(44.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .active(|s| s.bg(p.pressed))
                    .child(icon("chevron-left-sw2_2", 22., p.primary))
                    .on_click(move |_, window, cx| back(window, cx)),
            )
            .child(title_area)
            .child(
                header_button("session-artifacts", "file-text", 19., cx)
                    .on_click(cx.listener(|this, _, _, cx| this.show_artifacts(cx))),
            )
            .child(
                header_button("find-in-conversation", "search", 19., cx)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_find(window, cx))),
            )
            .when_some(panel.zip(project), |header, (panels, project)| {
                header.child(
                    header_button("open-right-panel", "panel-right", 20., cx).on_click(
                        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                            dock::present(
                                &panels,
                                DockContext::new(project.clone(), Some(session.clone()), None),
                                cx,
                            )
                        },
                    ),
                )
            })
            .into_any_element()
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
        if let Some(facts) = &mut self.streamed.facts {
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
        let Some(row) = self.rows.iter().position(|r| r.key() == active.entry_id) else {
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
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.))
                .pl(px(10.))
                .pr(px(4.))
                .py(px(3.))
                .rounded(px(8.))
                .bg(p.bg)
                .border_1()
                .border_color(p.border)
                .shadow(crate::ui::elevation::floating_shadow(cx))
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

fn header_button(
    id: &'static str,
    glyph: &'static str,
    size: f32,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let p = cx.palette();
    div()
        .id(SharedString::from(id))
        .size(px(44.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .active(|s| s.bg(p.pressed))
        .child(icon(glyph, size, p.t300))
}
