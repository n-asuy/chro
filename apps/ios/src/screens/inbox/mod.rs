//! The Inbox tab: a grouped table of the sessions waiting for an answer, which
//! can be given in place, then of the unread finished and failed runs.
mod answer_sheet;
mod waiting;

use crate::screens::session::question_flow::view::{
    choice, pill_button, policy_line, sandbox_badge, tool_params, Choice, Countdown,
};
use crate::screens::session::question_flow::QuestionFlow;
use crate::screens::sessions::attention::{InboxItem, InboxSections, InboxState};
use crate::screens::sessions::sheets::SessionRowMenu;
use crate::screens::sessions::store::{self, Workspace};
use crate::services::composer::AgentKind;
use crate::services::conversation::{
    ApprovalResponse, ConversationService, McpPrompt, PendingApproval, WaitingApproval,
};
use crate::services::sessions::{MergeState, SessionSummary};
use crate::services::Client;
use crate::shell::tabs::covered_bottom;
use crate::shell::{Route, Tab};
use crate::theme::{Palette, TextStyle, TextStyled, ThemeExt};
use crate::ui::agent_logo::agent_logo_or_fallback;
use crate::ui::long_press::long_press_target;
use crate::ui::menu::{self, MenuChoice};
use crate::ui::{glyphs, icon, sheet_header};
use answer_sheet::AnswerSheet;
use chrono::{DateTime, Local};
use gpui::{
    div, prelude::*, px, rgb, AnyElement, App, Context, Entity, IntoElement, SharedString,
    WeakEntity, Window,
};
use std::collections::HashMap;
use waiting::WaitingApprovals;

/// A result's time: the clock today, the day before that.
fn result_time(at: DateTime<Local>, now: DateTime<Local>) -> String {
    let format = if at.date_naive() == now.date_naive() {
        "%-H:%M"
    } else {
        "%b %-d"
    };
    at.format(format).to_string()
}

pub struct InboxScreen {
    workspace: Entity<Workspace>,
    waiting: Entity<WaitingApprovals>,
}

impl InboxScreen {
    pub fn new(workspace: Entity<Workspace>, client: Client, cx: &mut Context<Self>) -> Self {
        let service = ConversationService::new(client);
        let waiting = cx.new(|_| WaitingApprovals::new(service, workspace.downgrade()));
        cx.observe(&workspace, |this, _, cx| {
            this.follow_waiting(cx);
            cx.notify();
        })
        .detach();
        cx.observe(&waiting, |_, _, cx| cx.notify()).detach();
        let mut screen = Self { workspace, waiting };
        screen.follow_waiting(cx);
        screen
    }

    /// Approvals are read only while this tab is shown.
    fn follow_waiting(&mut self, cx: &mut Context<Self>) {
        let sessions: HashMap<String, InboxState> = {
            let workspace = self.workspace.read(cx);
            match workspace.tab() {
                Tab::Inbox => workspace
                    .inbox_items()
                    .into_iter()
                    // Tool approvals need not set the session's awaiting_input flag.
                    .filter(|item| matches!(item.state, InboxState::Waiting | InboxState::Running))
                    .map(|item| (item.id, item.state))
                    .collect(),
                _ => HashMap::new(),
            }
        };
        self.waiting
            .update(cx, |waiting, cx| waiting.follow(sessions, cx));
    }

    /// Both groups; the question that times out first leads.
    fn sections(&self, cx: &App) -> InboxSections {
        self.waiting
            .read(cx)
            .sections(self.workspace.read(cx).inbox_items())
    }

    /// Opens the conversation; a result opened from here reads as viewed.
    fn open_session(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |workspace, cx| {
            workspace.mark_viewed_quietly(id, cx);
            workspace.open_session(id, window, cx);
        });
    }

    fn present_row_menu(&self, id: String, cx: &mut App) {
        let view = SessionRowMenu::view(self.workspace.downgrade(), id, cx);
        let sheets = self.workspace.read(cx).shell.sheets.clone();
        sheets.update(cx, |sheets, cx| sheets.present(view, false, cx));
    }

    fn open_answer_sheet(
        &mut self,
        session: &SessionSummary,
        approval_id: String,
        on_other: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sheets = self.workspace.read(cx).shell.sheets.clone();
        AnswerSheet::present(
            self.waiting.clone(),
            session.id.clone(),
            approval_id,
            agent_of(session).display_name(),
            on_other,
            sheets,
            window,
            cx,
        );
    }

    /// The bar over the table: its menu, as the title scrolls with the rows.
    fn top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        div()
            .w_full()
            .h(px(48.))
            .px(px(16.))
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .child(
                div()
                    .id("inbox-menu")
                    .size(px(40.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(20.))
                    .bg(p.bg)
                    .active(|s| s.opacity(0.7))
                    .child(icon("ellipsis", 19., p.fg))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let sheets = this.workspace.read(cx).shell.sheets.clone();
                        let workspace = this.workspace.downgrade();
                        let view = cx.new(|_| InboxMenu { workspace }).into();
                        sheets.update(cx, |sheets, cx| sheets.present(view, false, cx));
                    })),
            )
    }

    /// A waiting session: who asks, the time left, the question and its answers.
    fn waiting_row(
        &self,
        session: &SessionSummary,
        is_first: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let waiting = self.waiting.read(cx);
        let approval = waiting.approval(&session.id).cloned();
        let responding = approval
            .as_ref()
            .is_some_and(|w| waiting.is_responding(w.approval.approval_id()));
        let (open_id, menu_id) = (session.id.clone(), session.id.clone());
        let screen = cx.entity().downgrade();
        div()
            .id(SharedString::from(format!("inbox-waiting-{}", session.id)))
            .when(!is_first, |row| {
                row.child(div().ml(px(14.)).h(px(0.5)).bg(p.border))
            })
            .child(
                div()
                    .px(px(14.))
                    .py(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .when(responding, |row| row.opacity(0.5))
                    .child(self.asker_line(session, approval.as_ref(), cx))
                    .child(
                        div()
                            .id("inbox-question")
                            .relative()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .active(|s| s.opacity(0.6))
                            .child(long_press_target(move |_, cx| {
                                screen
                                    .update(cx, |this, cx| {
                                        this.present_row_menu(menu_id.clone(), cx)
                                    })
                                    .ok();
                            }))
                            .child(
                                div()
                                    .text_style(TextStyle::new(15.).weight(600.).line_height(1.35))
                                    .text_color(p.fg)
                                    .child(session.display_title().to_owned()),
                            )
                            .when_some(approval.as_ref(), |column, waiting| {
                                column.child(
                                    div()
                                        .text_style(TextStyle::new(14.).line_height(1.5))
                                        .text_color(p.t200)
                                        .line_clamp(3)
                                        .text_ellipsis()
                                        .child(asked_text(&waiting.approval)),
                                )
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_session(&open_id, window, cx)
                            })),
                    )
                    .children(approval.map(|waiting| match waiting.approval {
                        PendingApproval::Question { approval_id, .. } => {
                            self.question_answers(session, approval_id, cx)
                        }
                        PendingApproval::Mcp {
                            approval_id,
                            prompt,
                        } => self.tool_answers(session, approval_id, &prompt, cx),
                    })),
            )
            .into_any_element()
    }

    /// The agent, the session that delegated the work (or else the project),
    /// and the time left.
    fn asker_line(
        &self,
        session: &SessionSummary,
        approval: Option<&WaitingApproval>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let workspace = self.workspace.read(cx);
        let delegator = session
            .delegated_from_id
            .as_deref()
            .and_then(|id| workspace.session(id));
        let project = workspace.project_name(&session.project_id);
        let origin = div()
            .id("inbox-origin")
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .text_style(TextStyle::new(12.5))
            .text_color(p.t300);
        let name = |name: String| {
            div()
                .min_w_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(name)
        };
        let origin = match delegator {
            Some(delegator) => origin
                .child(name(delegator.display_title().to_owned()))
                .child(icon("chevron-right", 11., p.t300))
                .active(|s| s.opacity(0.6))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_session(&delegator.id, window, cx)
                })),
            None => origin.children(project.map(name)),
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .size(px(22.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .bg(p.muted)
                    .child(session_logo(session, 15., &p)),
            )
            .child(div().flex_1().min_w_0().flex().child(origin))
            .children(
                approval
                    .and_then(|w| w.timeout_at)
                    .map(|at| Countdown::new(at, p.fg)),
            )
            .into_any_element()
    }

    /// A plain question's options, sent once one is chosen; a longer one opens
    /// the answer sheet.
    fn question_answers(
        &self,
        session: &SessionSummary,
        approval_id: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let Some(flow) = self.waiting.read(cx).flow(&approval_id).cloned() else {
            return div().into_any_element();
        };
        let open = {
            let (session, approval_id) = (session.clone(), approval_id.clone());
            move |on_other: bool| {
                let (session, approval_id) = (session.clone(), approval_id.clone());
                move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                    this.open_answer_sheet(&session, approval_id.clone(), on_other, window, cx)
                }
            }
        };
        let open_sheet = open(false);
        if !flow.is_plain() {
            return div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .text_style(TextStyle::new(12.5))
                        .text_color(p.t300)
                        .child(match flow.total() {
                            1 => format!("{} options", flow.current().options.len()),
                            _ => flow.heading(),
                        }),
                )
                .child(
                    pill_button("inbox-open", "Open", true, true, cx)
                        .w(px(150.))
                        .on_click(
                            cx.listener(move |this, _, window, cx| open_sheet(this, window, cx)),
                        ),
                )
                .into_any_element();
        }
        let open_other = open(true);
        let (typed, can_send) = (flow.other_text().trim().to_owned(), flow.can_confirm());
        let has_typed = !typed.is_empty();
        let other = Choice {
            placeholder: !has_typed,
            ..Choice::button(
                if has_typed {
                    &typed
                } else {
                    "Type your own answer"
                },
                has_typed,
            )
        };
        let send_id = session.id.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(
                        flow.current()
                            .options
                            .iter()
                            .enumerate()
                            .map(|(n, option)| {
                                let (label, recommended) = option.shown();
                                let id = session.id.clone();
                                choice(
                                    ("inbox-option", n),
                                    Choice {
                                        recommended,
                                        ..Choice::button(label, flow.is_selected(n))
                                    },
                                    cx,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.waiting.update(cx, |waiting, cx| {
                                            waiting.step(
                                                &id,
                                                |flow| {
                                                    flow.choose(n);
                                                    None
                                                },
                                                cx,
                                            )
                                        })
                                    },
                                ))
                            }),
                    )
                    .child(choice("inbox-other", other, cx).on_click(
                        cx.listener(move |this, _, window, cx| open_other(this, window, cx)),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(
                        pill_button("inbox-open", "Open", false, true, cx)
                            .flex_1()
                            .on_click(
                                cx.listener(move |this, _, window, cx| {
                                    open_sheet(this, window, cx)
                                }),
                            ),
                    )
                    .child(
                        pill_button("inbox-send", "Send", true, can_send, cx)
                            .flex_1()
                            .when(can_send, |button| {
                                button.on_click(cx.listener(move |this, _, _, cx| {
                                    this.waiting.update(cx, |waiting, cx| {
                                        waiting.step(&send_id, QuestionFlow::confirm, cx)
                                    })
                                }))
                            }),
                    ),
            )
            .into_any_element()
    }

    /// A tool call's parameters and decisions, sent once one is chosen.
    fn tool_answers(
        &self,
        session: &SessionSummary,
        approval_id: String,
        prompt: &McpPrompt,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let decision = self.waiting.read(cx).decision(&approval_id);
        let (open_id, send_id) = (session.id.clone(), session.id.clone());
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .text_style(TextStyle::new(12.5))
                    .text_color(p.t300)
                    .child(
                        div()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(prompt.header_label()),
                    )
                    .children(sandbox_badge(prompt, cx)),
            )
            .children(policy_line(prompt, cx))
            .children(tool_params(prompt, cx))
            .child(div().flex().flex_col().gap(px(6.)).children(
                prompt.options.iter().enumerate().map(|(n, option)| {
                    let (option, approval_id) = (*option, approval_id.clone());
                    choice(
                        ("inbox-decision", n),
                        Choice {
                            detail: option.detail(),
                            ..Choice::button(option.title(), decision == Some(option))
                        },
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.waiting
                            .update(cx, |waiting, cx| waiting.decide(&approval_id, option, cx))
                    }))
                }),
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(
                        pill_button("inbox-open", "Open", false, true, cx)
                            .flex_1()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_session(&open_id, window, cx)
                            })),
                    )
                    .child(
                        pill_button("inbox-send", "Send", true, decision.is_some(), cx)
                            .flex_1()
                            .when_some(decision, |button, decision| {
                                button.on_click(cx.listener(move |this, _, _, cx| {
                                    this.waiting.update(cx, |waiting, cx| {
                                        waiting.respond(
                                            &send_id,
                                            ApprovalResponse::Mcp(decision),
                                            cx,
                                        )
                                    })
                                }))
                            }),
                    ),
            )
            .into_any_element()
    }

    /// An unread result: the agent, the session, where and how it ended.
    fn unread_row(
        &self,
        item: &InboxItem,
        session: &SessionSummary,
        is_first: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let failed = item.state == InboxState::Failed;
        let project = self
            .workspace
            .read(cx)
            .project_name(&session.project_id)
            .filter(|name| !name.is_empty());
        let time = result_time(item.updated_at.with_timezone(&Local), Local::now());
        let (open_id, menu_id) = (session.id.clone(), session.id.clone());
        let screen = cx.entity().downgrade();
        div()
            .id(SharedString::from(format!("inbox-unread-{}", session.id)))
            .relative()
            .active(|s| s.bg(p.pressed))
            .when(!is_first, |row| {
                row.child(
                    div()
                        .absolute()
                        .top_0()
                        .left(px(46.))
                        .right_0()
                        .h(px(0.5))
                        .bg(p.border),
                )
            })
            .child(long_press_target(move |_, cx| {
                screen
                    .update(cx, |this, cx| this.present_row_menu(menu_id.clone(), cx))
                    .ok();
            }))
            .child(
                div()
                    .px(px(14.))
                    .py(px(11.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(22.))
                            .flex_none()
                            .flex()
                            .justify_center()
                            .child(session_logo(session, 16., &p)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_style(TextStyle::new(14.5).weight(500.))
                                    .text_color(p.fg)
                                    .child(session.display_title().to_owned()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.))
                                    .text_style(TextStyle::new(12.))
                                    .text_color(p.t300)
                                    .when_some(project, |line, project| {
                                        line.child(
                                            div()
                                                .min_w_0()
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .child(project),
                                        )
                                        .child("·")
                                    })
                                    .child(
                                        div()
                                            .flex_none()
                                            .when(failed, |state| state.text_color(p.destructive))
                                            .child(item.state.label()),
                                    )
                                    .child("·")
                                    .child(div().flex_none().child(time)),
                            ),
                    )
                    .children(session.merge_state.map(|merge| pr_badge(merge, &p)))
                    .child(div().size(px(9.)).flex_none().rounded_full().bg(if failed {
                        p.destructive
                    } else {
                        p.primary
                    })),
            )
            .on_click(
                cx.listener(move |this, _, window, cx| this.open_session(&open_id, window, cx)),
            )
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

/// What a waiting session asks, in its words.
fn asked_text(approval: &PendingApproval) -> String {
    match approval {
        PendingApproval::Question { questions, .. } => questions
            .first()
            .map(|question| question.question.clone())
            .unwrap_or_default(),
        PendingApproval::Mcp { prompt, .. } => prompt.message.clone(),
    }
}

/// The agent of the session's latest run, or the one it starts with.
fn agent_of(session: &SessionSummary) -> AgentKind {
    session
        .last_executor
        .clone()
        .map_or_else(|| session.agent.clone(), AgentKind)
}

fn session_logo(session: &SessionSummary, size: f32, p: &Palette) -> AnyElement {
    let agent = agent_of(session);
    agent_logo_or_fallback(agent.raw(), &agent.display_name(), size, p.fg)
}

/// A group's heading over its white rounded table.
fn group(title: String, rows: Vec<AnyElement>, p: &Palette) -> impl IntoElement {
    div()
        .w_full()
        .pb(px(18.))
        .child(
            div()
                .px(px(32.))
                .pb(px(6.))
                .text_style(TextStyle::new(13.).weight(600.))
                .text_color(p.t300)
                .child(title),
        )
        .child(
            div()
                .mx(px(16.))
                .rounded(px(14.))
                .overflow_hidden()
                .bg(p.bg)
                .children(rows),
        )
}

impl Render for InboxScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let sections = self.sections(cx);
        let find = |items: Vec<InboxItem>, cx: &App| -> Vec<(InboxItem, SessionSummary)> {
            let workspace = self.workspace.read(cx);
            items
                .into_iter()
                .filter_map(|item| workspace.session(&item.id).map(|session| (item, session)))
                .collect()
        };
        let (waiting, unread) = (find(sections.waiting, cx), find(sections.unread, cx));
        let waiting: Vec<AnyElement> = waiting
            .iter()
            .enumerate()
            .map(|(n, (_, session))| self.waiting_row(session, n == 0, cx))
            .collect();
        let unread: Vec<AnyElement> = unread
            .iter()
            .enumerate()
            .map(|(n, (item, session))| self.unread_row(item, session, n == 0, cx))
            .collect();
        let is_empty = waiting.is_empty() && unread.is_empty();
        let title = div()
            .px(px(20.))
            .pt(px(4.))
            .pb(px(16.))
            .text_style(TextStyle::new(32.).weight(700.))
            .text_color(p.fg)
            .child("Inbox");
        let bottom = covered_bottom(&window.insets());
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(crate::ui::elevation::grouped_page(cx))
            .child(self.top_bar(cx))
            .map(|screen| {
                if is_empty {
                    return screen.child(title).child(self.empty_state(&p)).pb(bottom);
                }
                screen.child(
                    div()
                        .id("inbox-table")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        // The last rows scroll clear of the tab bar.
                        .mb(bottom)
                        .pb(px(24.))
                        .child(title)
                        .when(!waiting.is_empty(), |table| {
                            table.child(group(
                                format!("Needs you · {}", waiting.len()),
                                waiting,
                                &p,
                            ))
                        })
                        .when(!unread.is_empty(), |table| {
                            table.child(group(format!("Unread · {}", unread.len()), unread, &p))
                        }),
                )
            })
    }
}

/// The Inbox's own menu: a new chat, and marking every result read.
struct InboxMenu {
    workspace: WeakEntity<Workspace>,
}

impl InboxMenu {
    fn close(&self, cx: &mut App) {
        if let Some(workspace) = self.workspace.upgrade() {
            let sheets = workspace.read(cx).shell.sheets.clone();
            sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
        }
    }

    fn new_chat(&self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.workspace.clone();
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.open_scratch_chat(
                    move |project_id, window, cx| {
                        store::push(&target, Route::NewSession { project_id }, window, cx)
                    },
                    window,
                    cx,
                )
            })
            .ok();
    }
}

impl Render for InboxMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = cx.listener(|this, _, _, cx| this.close(cx));
        div()
            .flex()
            .flex_col()
            .child(sheet_header("Inbox", close, cx))
            .child(menu::menu([
                MenuChoice::new("inbox-new-chat", "New chat")
                    .icon("plus")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close(cx);
                        this.new_chat(window, cx);
                    }))
                    .into_any_element(),
                MenuChoice::new("inbox-mark-all-read", "Mark all as read")
                    .icon("check")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close(cx);
                        this.workspace
                            .update(cx, |workspace, cx| workspace.mark_all_read(cx))
                            .ok();
                    }))
                    .into_any_element(),
            ]))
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

#[cfg(test)]
mod tests;
