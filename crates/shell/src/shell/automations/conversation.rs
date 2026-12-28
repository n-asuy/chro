//! How an automation's runs divide the conversation of the session they ran
//! in: a divider before each run, a quiet line naming where a run an
//! external event started came from, runs with nothing to say folded into
//! one row (unfolded while searching), and a row for a run that failed
//! before it could start a turn.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use backend_protocol::{AutomationOrigin, AutomationRun, AutomationRunId, ConversationGroup};

use super::super::conversation::{RichConversationRow, RichConversationRowKind};
use super::super::*;
use crate::automations::format::{
    quiet_runs_label, run_divider_label, run_range_label, FormatContext,
};
use crate::automations::intake::{origin_line, origin_link, TriggerKind};
use crate::automations::timeline::{arrange_timeline, TimelineBlock, TimelineTurn};

/// Everything the conversation needs to place a session's automation runs.
pub(in crate::shell) struct AutomationTimelineRows {
    pub(in crate::shell) context: FormatContext,
    /// This session's runs, oldest first.
    runs: Vec<AutomationRun>,
    /// Where each of those runs an external event started came from.
    origins: HashMap<AutomationRunId, AutomationOrigin>,
    watched: HashSet<AutomationRunId>,
    unfolded: HashSet<String>,
    /// Show the runs the timeline would fold, so a search reaches them.
    unfold_all: bool,
    /// Changes whenever the rows built from this timeline would.
    pub(in crate::shell) fingerprint: u64,
}

/// A row an automation's runs add to the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum AutomationTimelineRow {
    /// Above a run an external event started: where it came from, and the
    /// thread to open when there is one.
    Origin {
        kind: TriggerKind,
        text: String,
        link: Option<OriginLink>,
    },
    /// The line above a run: when it was due and how it went.
    Divider { label: String },
    /// A run that failed before it could ask the agent anything.
    Failed { label: String },
    /// A folded run that has no turn: why it did not run.
    Skipped { text: String },
    /// Runs with nothing to say, folded into one toggle.
    Quiet {
        key: String,
        label: String,
        expanded: bool,
    },
}

/// The link after an origin line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct OriginLink {
    pub(in crate::shell) label: &'static str,
    pub(in crate::shell) url: String,
}

impl ChroShell {
    /// The timeline of the session a tab shows, once its runs are loaded.
    pub(in crate::shell) fn conversation_timeline(
        &self,
        tab_id: TabId,
    ) -> Option<AutomationTimelineRows> {
        let task = self.task_id_for_tab(tab_id)?;
        let (automation, runs) = self.session_timeline(task)?;
        let unfold_all = self.conversation_views.find_open(tab_id);
        let watched = self.automations.watched.clone();
        let unfolded = self.automations.unfolded.clone();
        let origins: HashMap<AutomationRunId, AutomationOrigin> = runs
            .iter()
            .filter_map(|run| {
                let origin = self.automations.store.origin(run.id)?;
                Some((run.id, origin.clone()))
            })
            .collect();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (
            automation.id,
            self.automations.revision,
            unfold_all,
            self.locale().language_tag(),
        )
            .hash(&mut hasher);
        // Relative day names ("今日") move at midnight in the automation's zone.
        let context = self.automation_context(&automation.timezone);
        let today = context.parts(self.utc_now());
        (today.year, today.month, today.day).hash(&mut hasher);
        let mut open: Vec<&String> = unfolded.iter().collect();
        open.sort();
        open.hash(&mut hasher);
        Some(AutomationTimelineRows {
            context,
            runs,
            origins,
            watched,
            unfolded,
            unfold_all,
            fingerprint: hasher.finish(),
        })
    }

    /// The conversation's rows with the automation's runs placed among them.
    /// `group_rows` builds the rows of one turn, its request left out when
    /// that repeats the one shown above.
    pub(in crate::shell) fn timeline_rows(
        &self,
        groups: Vec<ConversationGroup>,
        timeline: &AutomationTimelineRows,
        mut group_rows: impl FnMut(ConversationGroup, bool) -> Vec<RichConversationRow>,
    ) -> Vec<RichConversationRow> {
        let now = self.utc_now();
        let context = &timeline.context;
        let turns: Vec<TimelineTurn> = groups.iter().map(describe_group).collect();
        let blocks = arrange_timeline(&turns, &timeline.runs, &timeline.watched);
        let mut groups: Vec<Option<ConversationGroup>> = groups.into_iter().map(Some).collect();
        let mut take = |index: usize| groups.get_mut(index).and_then(Option::take);
        let mut rows = Vec::new();
        let row = |key: String, row: AutomationTimelineRow, search_text: String, spacing: f32| {
            RichConversationRow {
                group_key: key,
                kind: RichConversationRowKind::AutomationRun(row),
                search_text,
                spacing_after: spacing,
            }
        };
        let divider = |run: &AutomationRun| {
            let label = run_divider_label(run, now, context);
            row(
                format!("run-divider:{}", run.id),
                AutomationTimelineRow::Divider {
                    label: label.clone(),
                },
                label,
                0.0,
            )
        };
        for block in blocks {
            let key = block.key();
            match block {
                TimelineBlock::Turns {
                    run,
                    hide_request,
                    turns,
                } => {
                    if let Some(run) = &run {
                        if let Some(origin) = timeline.origins.get(&run.id) {
                            let text = origin_line(origin, context.locale);
                            let link =
                                origin_link(origin, context.locale).map(|label| OriginLink {
                                    label,
                                    url: origin.thread_url.clone(),
                                });
                            rows.push(row(
                                format!("run-origin:{}", run.id),
                                AutomationTimelineRow::Origin {
                                    kind: TriggerKind::of(&origin.trigger)
                                        .unwrap_or(TriggerKind::Webhook),
                                    text: text.clone(),
                                    link,
                                },
                                text,
                                0.0,
                            ));
                        }
                        rows.push(divider(run));
                    }
                    for index in turns {
                        if let Some(group) = take(index) {
                            rows.extend(group_rows(group, hide_request));
                        }
                    }
                }
                TimelineBlock::Failed { run } => {
                    let time = run_range_label(&[&run], now, context);
                    let mut label = context.t_with(T::AutomationRunFailedAt, &[("time", &time)]);
                    if let Some(detail) = &run.detail {
                        label.push_str(": ");
                        label.push_str(detail);
                    }
                    rows.push(row(
                        key,
                        AutomationTimelineRow::Failed {
                            label: label.clone(),
                        },
                        label,
                        12.0,
                    ));
                }
                TimelineBlock::Quiet { runs } => {
                    let all: Vec<&AutomationRun> = runs.iter().map(|quiet| &quiet.run).collect();
                    let range = run_range_label(&all, now, context);
                    rows.push(row(
                        format!("{key}:range"),
                        AutomationTimelineRow::Divider {
                            label: range.clone(),
                        },
                        range,
                        0.0,
                    ));
                    let expanded = timeline.unfold_all || timeline.unfolded.contains(&key);
                    let label = quiet_runs_label(&all, context.locale);
                    rows.push(row(
                        key.clone(),
                        AutomationTimelineRow::Quiet {
                            key: key.clone(),
                            label: label.clone(),
                            expanded,
                        },
                        label,
                        8.0,
                    ));
                    if !expanded {
                        continue;
                    }
                    for quiet in runs {
                        rows.push(divider(&quiet.run));
                        if quiet.turns.is_empty() {
                            let text =
                                quiet.run.detail.clone().unwrap_or_else(|| {
                                    quiet_runs_label(&[&quiet.run], context.locale)
                                });
                            rows.push(row(
                                format!("run-skipped:{}", quiet.run.id),
                                AutomationTimelineRow::Skipped { text: text.clone() },
                                text,
                                8.0,
                            ));
                        }
                        for index in quiet.turns {
                            if let Some(group) = take(index) {
                                rows.extend(group_rows(group, false));
                            }
                        }
                    }
                }
            }
        }
        rows
    }

    pub(in crate::shell) fn automation_timeline_row(
        &self,
        tab_id: TabId,
        row: &AutomationTimelineRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match row {
            AutomationTimelineRow::Origin { kind, text, link } => {
                let mut line = div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .pt(px(8.0))
                    .text_size(px(12.0))
                    .text_color(p::muted())
                    .child(super::trigger_icon(*kind, 13.0))
                    .child(div().min_w_0().child(text.clone()));
                if let Some(link) = link {
                    let url = link.url.clone();
                    line = line.child("·").child(
                        div()
                            .id(SharedString::from(format!("run-origin-link-{url}")))
                            .flex()
                            .items_center()
                            .gap(px(3.0))
                            .cursor_pointer()
                            .text_color(p::blue())
                            .hover(|style| style.underline())
                            .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                                shell.open_external_url(&url, cx)
                            }))
                            .child(link.label)
                            .child(icon("external-link", 11.0, p::blue())),
                    );
                }
                line.into_any_element()
            }
            AutomationTimelineRow::Divider { label } => run_divider(label.clone()),
            AutomationTimelineRow::Failed { label } => div()
                .py(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(6.0))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(p::error_alpha(0.3))
                        .text_size(px(12.5))
                        .text_color(p::icon_fg())
                        .child(
                            div()
                                .mt(px(2.0))
                                .child(icon("circle-alert", 14.0, p::error_text())),
                        )
                        .child(div().min_w_0().child(label.clone())),
                )
                .into_any_element(),
            AutomationTimelineRow::Skipped { text } => div()
                .pb(px(8.0))
                .text_size(px(12.0))
                .text_color(p::quiet_text())
                .child(text.clone())
                .into_any_element(),
            AutomationTimelineRow::Quiet {
                key,
                label,
                expanded,
            } => {
                let toggle = key.clone();
                let expanded = *expanded;
                div()
                    .id(SharedString::from(format!("quiet-runs-{key}")))
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(7.0))
                    .bg(p::hover())
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .text_color(p::quiet_text())
                    .hover(|style| style.text_color(p::icon_fg()))
                    .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                        shell.toggle_folded_runs(tab_id, &toggle, cx)
                    }))
                    .child(icon("archive", 12.0, p::quiet_text()))
                    .child(div().flex_1().min_w_0().child(label.clone()))
                    .child(icon(
                        if expanded {
                            "chevron-up"
                        } else {
                            "chevron-down"
                        },
                        12.0,
                        p::quiet_text(),
                    ))
                    .into_any_element()
            }
        }
    }
}

/// One turn as the timeline places it: its task run, request and time.
fn describe_group(group: &ConversationGroup) -> TimelineTurn {
    let request = group
        .user_entry
        .as_ref()
        .and_then(|entry| entry.normalized());
    TimelineTurn {
        run_id: group
            .user_entry
            .as_ref()
            .or(group.following_entries.first())
            .map(|entry| entry.run_id),
        request: request.map(|entry| entry.content.clone()),
        at: request
            .and_then(|entry| entry.timestamp.as_deref())
            .and_then(|timestamp| chrono::DateTime::parse_from_rfc3339(timestamp).ok())
            .map(|timestamp| timestamp.with_timezone(&chrono::Utc)),
    }
}

/// A hairline with a clock and the run's time in its middle.
fn run_divider(label: String) -> AnyElement {
    let line = || div().h(px(1.0)).flex_1().bg(p::card_border());
    div()
        .flex()
        .items_center()
        .gap(px(10.0))
        .py(px(8.0))
        .text_size(px(11.5))
        .text_color(p::muted())
        .child(line())
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(5.0))
                .child(icon("calendar-check", 12.0, p::muted()))
                .child(label),
        )
        .child(line())
        .into_any_element()
}
