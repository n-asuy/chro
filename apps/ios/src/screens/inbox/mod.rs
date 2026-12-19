//! The Inbox tab (`crates/shell/src/inbox.rs`, `crates/shell/src/session_card.rs`):
//! pages through sessions waiting on input (oldest first) and unread finished
//! or failed runs (newest first), embedding the live 2-turn conversation,
//! inline approval cards, and reply composer for the focused session.
use crate::screens::dock::Panels;
use crate::screens::session::{SessionContext, SessionScreen};
use crate::screens::sessions::attention::{InboxPager, InboxState, PagerIndicator};
use crate::screens::sessions::layout::session_icon;
use crate::screens::sessions::sheets::SessionIconSheet;
use crate::screens::sessions::store::{self, Workspace};
use crate::services::conversation::ConversationService;
use crate::services::sessions::{MergeState, SessionSummary};
use crate::services::Client;
use crate::shell::tabs::covered_bottom;
use crate::shell::{PanelRoute, Route, Tab};
use crate::theme::{Palette, TextStyle, TextStyled, ThemeExt};
use crate::ui::agent_logo::agent_logo_by_name;
use crate::ui::{glyphs, icon};
use chrono::{DateTime, Utc};
use gpui::{
    div, prelude::*, px, rgb, AnyElement, App, Context, ElementId, Entity, IntoElement,
    SharedString, Window,
};
use server_contract::TaskId;
use std::collections::HashSet;
use std::rc::Rc;

pub struct InboxScreen {
    workspace: Entity<Workspace>,
    client: Client,
    panels: Option<Rc<Panels>>,
    pager: InboxPager,
    embedded: Option<(String, Entity<SessionScreen>)>,
    marked_viewed: HashSet<(String, DateTime<Utc>)>,
}

impl InboxScreen {
    pub fn new(
        workspace: Entity<Workspace>,
        client: Client,
        panels: Option<Rc<Panels>>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&workspace, |this, workspace, cx| {
            // The card's conversation is live only while this tab is shown.
            if workspace.read(cx).tab() != Tab::Inbox {
                this.embedded = None;
            }
            this.sync(cx);
            cx.notify();
        })
        .detach();
        let mut screen = Self {
            workspace,
            client,
            panels,
            pager: InboxPager::default(),
            embedded: None,
            marked_viewed: HashSet::new(),
        };
        screen.sync(cx);
        screen
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        let (items, existing) = {
            let w = self.workspace.read(cx);
            let items = w.inbox_items();
            let existing: HashSet<String> = w.sessions().into_iter().map(|s| s.id).collect();
            (items, existing)
        };
        self.pager.sync(&items, &existing);
        self.mark_cursor_viewed_if_finished(cx);
    }

    fn mark_cursor_viewed_if_finished(&mut self, cx: &mut Context<Self>) {
        let Some(cursor) = self.pager.cursor.clone() else {
            return;
        };
        let to_mark = {
            let w = self.workspace.read(cx);
            w.session(&cursor).and_then(|session| {
                let state = w.inbox_state(&session)?;
                matches!(state, InboxState::Completed | InboxState::Failed)
                    .then_some((session.id, session.updated_at))
            })
        };
        if let Some((id, updated_at)) = to_mark {
            if self.marked_viewed.insert((id.clone(), updated_at)) {
                self.workspace
                    .update(cx, |w, cx| w.mark_viewed_quietly(&id, cx));
            }
        }
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let before = self.pager.cursor.clone();
        self.pager.step(delta);
        if self.pager.cursor != before {
            self.embedded = None;
            self.mark_cursor_viewed_if_finished(cx);
            cx.notify();
        }
    }

    fn open_full_session(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        // Drop the embedded card first so `SessionMemories` captures any in-progress draft.
        self.embedded = None;
        self.workspace
            .update(cx, |w, cx| w.open_session(&id, window, cx));
    }

    fn ensure_embedded(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<SessionScreen>> {
        let on_top = {
            let workspace = self.workspace.read(cx);
            workspace.tab() == Tab::Inbox
                && workspace
                    .navigator()
                    .is_none_or(|nav| nav.read(cx).top().is_none())
        };
        if !on_top {
            self.embedded = None;
            return None;
        }
        let Some(cursor) = self.pager.cursor.clone() else {
            self.embedded = None;
            return None;
        };
        if let Some((current_id, screen)) = &self.embedded {
            if current_id == &cursor {
                return Some(screen.clone());
            }
        }
        let (shell, system) = {
            let w = self.workspace.read(cx);
            (w.shell.clone(), w.system.clone())
        };
        let weak = self.workspace.downgrade();
        let on_back = Rc::new(move |_: &mut Window, cx: &mut App| {
            store::pop(&weak, cx);
        });
        let context = SessionContext {
            service: ConversationService::new(self.client.clone()),
            shell,
            on_back,
            panels: self.panels.clone(),
            system,
        };
        let id = cursor.clone();
        let screen = cx.new(|cx| SessionScreen::new_card(id, context, window, cx));
        self.embedded = Some((cursor, screen.clone()));
        Some(screen)
    }

    fn top_bar(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let indicator = self.pager.indicator();
        let can_prev = self.pager.index > 0;
        let can_next = self.pager.index + 1 < self.pager.order.len();
        let current_project = self
            .pager
            .cursor
            .as_deref()
            .and_then(|id| self.workspace.read(cx).session(id))
            .map(|s| s.project_id)
            .filter(|pid| !self.workspace.read(cx).is_scratch(pid));

        div()
            .w_full()
            .h(px(48.))
            .pl(px(16.))
            .pr(px(4.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .border_b_1()
            .border_color(p.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_style(crate::ui::text::NAV_TITLE)
                            .text_color(p.fg)
                            .child("Inbox"),
                    )
                    .when_some(indicator, |row, ind| row.child(pager_indicator(ind, p))),
            )
            .child(div().flex_1())
            .when(self.pager.order.len() > 1, |bar| {
                bar.child(
                    nav_icon_button("inbox-prev", "chevron-left", can_prev, p)
                        .when(can_prev, |btn| {
                            btn.on_click(cx.listener(|this, _, _, cx| this.step(-1, cx)))
                        }),
                )
                .child(
                    nav_icon_button("inbox-next", "chevron-right", can_next, p)
                        .when(can_next, |btn| {
                            btn.on_click(cx.listener(|this, _, _, cx| this.step(1, cx)))
                        }),
                )
            })
            .child(
                nav_icon_button("inbox-new-chat", "plus", true, p).on_click({
                    let workspace = self.workspace.clone();
                    move |_, window, cx| {
                        let weak = workspace.downgrade();
                        if let Some(project_id) = current_project.clone() {
                            store::push(&weak, Route::NewSession { project_id }, window, cx);
                        } else {
                            workspace.update(cx, |w, cx| {
                                let target = weak.clone();
                                w.open_scratch_chat(
                                    move |project_id, window, cx| {
                                        store::push(
                                            &target,
                                            Route::NewSession { project_id },
                                            window,
                                            cx,
                                        );
                                    },
                                    window,
                                    cx,
                                );
                            });
                        }
                    }
                }),
            )
            .into_any_element()
    }

    fn card_header(
        &self,
        session: &SessionSummary,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let w = self.workspace.read(cx);
        let state = w.inbox_state(session).unwrap_or(InboxState::Completed);
        let project_name = w.project_name(&session.project_id);
        let automation = session
            .id
            .parse::<TaskId>()
            .ok()
            .and_then(|id| w.automations.automation_for_session(id));
        let icon_name = session_icon(session.icon.as_deref()).to_owned();
        let executor = session
            .last_executor
            .as_deref()
            .or_else(|| Some(session.agent.raw()));
        let status_dot_color = match state {
            InboxState::Waiting => p.amber,
            InboxState::Running => p.primary,
            InboxState::Completed => p.emerald500,
            InboxState::Failed => p.destructive,
        };
        let meta_text = match project_name.as_deref() {
            Some(project) if !project.is_empty() => format!("{} · {project}", state.label()),
            _ => state.label().to_owned(),
        };
        let branch_label: Option<String> =
            session
                .branch
                .as_deref()
                .filter(|b| !b.is_empty())
                .map(|b| {
                    match session
                        .target_branch
                        .as_deref()
                        .filter(|t| !t.is_empty() && *t != b)
                    {
                        Some(target) => format!("{b} · {target}"),
                        None => b.to_owned(),
                    }
                });

        let session_id = session.id.clone();
        let open_title_id = session.id.clone();
        let open_btn_id = session.id.clone();
        let diff_session_id = session.id.clone();
        let workspace_weak = self.workspace.downgrade();
        let sheets = w.shell.sheets.clone();

        div()
            .w_full()
            .px(px(14.))
            .py(px(10.))
            .bg(p.bg90)
            .border_b_1()
            .border_color(p.border)
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("inbox-card-icon")
                            .size(px(32.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(7.))
                            .bg(p.bg)
                            .border_1()
                            .border_color(p.border)
                            .active(|s| s.bg(p.pressed))
                            .child(glyphs::session_icon(&icon_name, 17., p.t200))
                            .on_click({
                                let weak = workspace_weak.clone();
                                move |_, _, cx| {
                                    let view = SessionIconSheet::view(
                                        weak.clone(),
                                        session_id.clone(),
                                        cx,
                                    );
                                    sheets.update(cx, |s, cx| s.present(view, false, cx));
                                }
                            }),
                    )
                    .child(
                        div()
                            .id("inbox-card-title")
                            .flex_1()
                            .min_w_0()
                            .py(px(2.))
                            .text_style(TextStyle::new(15.5).weight(600.))
                            .text_color(p.fg)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(session.display_title().to_owned())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_full_session(open_title_id.clone(), window, cx);
                            })),
                    )
                    .child(
                        div()
                            .id("inbox-open-session")
                            .h(px(30.))
                            .px(px(9.))
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .rounded(px(6.))
                            .bg(p.bg)
                            .border_1()
                            .border_color(p.border)
                            .active(|s| s.bg(p.pressed))
                            .text_style(TextStyle::new(12.5).weight(500.))
                            .text_color(p.t200)
                            .child("Open")
                            .child(icon("external-link", 12.5, p.t300))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_full_session(open_btn_id.clone(), window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(7.))
                    .when_some(agent_logo_by_name(executor, 13.5, p.t300), |row, logo| {
                        row.child(logo)
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.))
                            .child(div().size(px(6.5)).rounded_full().bg(status_dot_color))
                            .child(
                                div()
                                    .text_style(TextStyle::new(13.))
                                    .text_color(p.t300)
                                    .child(meta_text),
                            ),
                    )
                    .when_some(session.merge_state, |row, merge| {
                        row.child(pr_badge(merge, p))
                    })
                    .when_some(branch_label, |row, label| {
                        let weak = workspace_weak.clone();
                        row.child(
                            div()
                                .id("inbox-card-branch")
                                .max_w(px(190.))
                                .px(px(6.))
                                .py(px(1.5))
                                .rounded(px(5.))
                                .bg(p.bg)
                                .border_1()
                                .border_color(p.border)
                                .active(|s| s.bg(p.pressed))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.))
                                .child(icon("git-branch", 11.5, p.t300))
                                .child(
                                    div()
                                        .min_w_0()
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .text_style(TextStyle::new(12.))
                                        .text_color(p.t300)
                                        .child(label),
                                )
                                .on_click(move |_, window, cx| {
                                    store::push(
                                        &weak,
                                        Route::Panel(PanelRoute::Diff {
                                            session_id: diff_session_id.clone(),
                                            path: None,
                                        }),
                                        window,
                                        cx,
                                    );
                                }),
                        )
                    }),
            )
            .when_some(automation, |col, auto| {
                col.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.))
                        .text_style(TextStyle::new(12.5))
                        .text_color(p.t300)
                        .child(icon("calendar-check", 13., p.t300))
                        .child(auto.name),
                )
            })
            .into_any_element()
    }

    fn empty_state(&self, p: &Palette) -> AnyElement {
        div()
            .flex_1()
            .w_full()
            .px(px(28.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .child(glyphs::glyph("brand/inbox-tray.svg", 32., p.t400))
            .child(
                div()
                    .pt(px(4.))
                    .text_style(TextStyle::new(16.).weight(500.))
                    .text_color(p.fg)
                    .child("All caught up"),
            )
            .child(
                div()
                    .text_center()
                    .text_style(TextStyle::new(13.5).line_height(1.45))
                    .text_color(p.t300)
                    .child("Questions waiting on your input and unread finished runs appear here."),
            )
            .into_any_element()
    }
}

impl Render for InboxScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let current_session = self
            .pager
            .cursor
            .as_deref()
            .and_then(|id| self.workspace.read(cx).session(id));
        let embedded = self.ensure_embedded(window, cx);
        let top_bar = self.top_bar(&p, cx);

        let body = match (current_session, embedded) {
            (Some(session), Some(card_screen)) => div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(self.card_header(&session, &p, cx))
                .child(div().flex_1().min_h_0().w_full().child(card_screen))
                .into_any_element(),
            (Some(session), None) => div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(self.card_header(&session, &p, cx))
                .child(div().flex_1())
                .into_any_element(),
            (None, _) => self.empty_state(&p),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            // The reply composer and the pager's card end above the tab bar.
            .pb(covered_bottom(&window.insets()))
            .child(top_bar)
            .child(body)
    }
}

fn nav_icon_button(
    id: &'static str,
    glyph: &'static str,
    enabled: bool,
    p: &Palette,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(id))
        .size(px(40.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .when(enabled, |s| s.active(|s| s.bg(p.pressed)))
        .child(icon(
            glyph,
            19.,
            if enabled {
                p.t200
            } else {
                p.t400.opacity(0.45)
            },
        ))
}

fn pager_indicator(ind: PagerIndicator, p: &Palette) -> AnyElement {
    if ind.dots {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .children((0..ind.total).map(|ix| {
                let active = ix == ind.index;
                div()
                    .id(ElementId::Name(format!("inbox-dot-{ix}").into()))
                    .size(if active { px(6.5) } else { px(5.) })
                    .rounded_full()
                    .bg(if active {
                        p.primary
                    } else {
                        p.t400.opacity(0.45)
                    })
            }))
            .into_any_element()
    } else {
        div()
            .px(px(7.))
            .py(px(1.5))
            .rounded_full()
            .bg(p.muted)
            .text_style(TextStyle::new(12.).weight(500.))
            .text_color(p.t300)
            .child(format!("{} / {}", ind.index + 1, ind.total))
            .into_any_element()
    }
}

pub fn pr_badge(merge: MergeState, p: &Palette) -> AnyElement {
    let _ = p;
    match merge {
        MergeState::Open => icon("git-pull-request", 13.5, rgb(0x16A34A).into()).into_any_element(),
        MergeState::Merged => glyphs::glyph(
            "brand/git-pull-request-merged.svg",
            13.5,
            rgb(0x8B5CF6).into(),
        )
        .into_any_element(),
    }
}
