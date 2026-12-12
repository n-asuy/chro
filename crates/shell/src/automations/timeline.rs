//! How an automation's runs divide the conversation of the session they ran
//! in: a divider before each run, runs with nothing to say folded into one
//! row, and a row for a run that failed before it could start a turn.

use std::collections::HashSet;

use backend_protocol::{
    Automation, AutomationOutcome, AutomationRun, AutomationRunId, RunId, TaskId,
};
use chrono::{DateTime, Utc};

use domain_rules::prompt_markup::parse_context_from_content;

/// One request and everything after it, as the conversation groups entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TimelineTurn {
    /// The task run (turn) the request belongs to.
    pub(crate) run_id: Option<RunId>,
    /// What was asked; `None` when the turn has no request of its own.
    pub(crate) request: Option<String>,
    /// When it was asked, if known.
    pub(crate) at: Option<DateTime<Utc>>,
}

/// The part of a run that is in the conversation; none for a skipped run.
/// `turns` index the turns passed to [`arrange_timeline`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QuietRun {
    pub(crate) run: AutomationRun,
    pub(crate) turns: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TimelineBlock {
    Turns {
        /// The automation run these turns are, or `None` for a person's turn.
        run: Option<AutomationRun>,
        /// The request repeats the one already shown above.
        hide_request: bool,
        turns: Vec<usize>,
    },
    Quiet {
        runs: Vec<QuietRun>,
    },
    Failed {
        run: AutomationRun,
    },
}

impl TimelineBlock {
    /// A key stable across re-arrangements of the same history.
    pub(crate) fn key(&self) -> String {
        match self {
            Self::Turns { turns, .. } => format!("turns:{}", turns.first().copied().unwrap_or(0)),
            Self::Quiet { runs } => format!(
                "quiet:{}",
                runs.first()
                    .map(|quiet| quiet.run.id.to_string())
                    .unwrap_or_default()
            ),
            Self::Failed { run } => format!("failed:{}", run.id),
        }
    }
}

/// The runs that belong in a session's conversation, oldest first. A run that
/// never reached a session (skipped, or failed on the way) belongs to the
/// session the automation keeps; with a new session per run it belongs to
/// none. `runs` come newest first, as the detail route sends them.
pub(crate) fn session_timeline_runs(
    automation: &Automation,
    runs: &[AutomationRun],
    task_id: TaskId,
) -> Vec<AutomationRun> {
    let keeps_this_session = automation.reuse_session && automation.session_id == Some(task_id);
    runs.iter()
        .rev()
        .filter(|run| match run.session_id {
            None => keeps_this_session,
            Some(session) => session == task_id,
        })
        .cloned()
        .collect()
}

pub(crate) fn is_quiet_run(run: &AutomationRun) -> bool {
    matches!(
        run.outcome,
        AutomationOutcome::NoReport
            | AutomationOutcome::SkippedPrecheck
            | AutomationOutcome::SkippedMissed
            | AutomationOutcome::SkippedOverlap
    )
}

/// When a run that has no turn came to nothing.
fn settled_at(run: &AutomationRun) -> DateTime<Utc> {
    run.finished_at.unwrap_or(run.scheduled_for)
}

/// `keep_open` names runs watched as they ran: these stay where they are when
/// they turn out quiet, so nothing folds away under the reader.
pub(crate) fn arrange_timeline(
    turns: &[TimelineTurn],
    runs: &[AutomationRun],
    keep_open: &HashSet<AutomationRunId>,
) -> Vec<TimelineBlock> {
    let by_turn = |run_id: Option<RunId>| {
        run_id.and_then(|id| runs.iter().find(|run| run.task_run_id == Some(id)))
    };
    let turnless: Vec<&AutomationRun> = runs
        .iter()
        .filter(|run| run.task_run_id.is_none() && run.outcome != AutomationOutcome::Running)
        .collect();
    let mut blocks: Vec<TimelineBlock> = Vec::new();
    let mut shown_request: Option<String> = None;
    let mut next = 0;
    let mut started = false;

    fn push_quiet(blocks: &mut Vec<TimelineBlock>, entry: QuietRun) {
        if let Some(TimelineBlock::Quiet { runs }) = blocks.last_mut() {
            runs.push(entry);
        } else {
            blocks.push(TimelineBlock::Quiet { runs: vec![entry] });
        }
    }
    fn push_turnless(blocks: &mut Vec<TimelineBlock>, run: &AutomationRun) {
        if is_quiet_run(run) {
            push_quiet(
                blocks,
                QuietRun {
                    run: run.clone(),
                    turns: Vec::new(),
                },
            );
        } else {
            blocks.push(TimelineBlock::Failed { run: run.clone() });
        }
    }

    let mut index = 0;
    while index < turns.len() {
        let first = &turns[index];
        let mut of_run = Vec::new();
        while index < turns.len() && turns[index].run_id == first.run_id {
            of_run.push(index);
            index += 1;
        }
        let run = by_turn(first.run_id);

        if let Some(at) = run.and_then(|run| run.started_at).or(first.at) {
            while let Some(candidate) = turnless.get(next) {
                if settled_at(candidate) > at {
                    break;
                }
                // Before the first loaded turn lies history that is not loaded.
                if started {
                    push_turnless(&mut blocks, candidate);
                }
                next += 1;
            }
        }
        started = true;

        if let Some(run) = run.filter(|run| is_quiet_run(run) && !keep_open.contains(&run.id)) {
            push_quiet(
                &mut blocks,
                QuietRun {
                    run: run.clone(),
                    turns: of_run,
                },
            );
            continue;
        }
        let request = first
            .request
            .as_deref()
            .map(|request| parse_context_from_content(request).text.trim().to_owned());
        let hide_request = run.is_some() && request.is_some() && request == shown_request;
        if run.is_some() && request.is_some() {
            shown_request = request;
        }
        blocks.push(TimelineBlock::Turns {
            run: run.cloned(),
            hide_request,
            turns: of_run,
        });
    }
    if started {
        for run in &turnless[next..] {
            push_turnless(&mut blocks, run);
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::super::list::tests::{automation, id, run};
    use super::*;
    use crate::automations::format::tests::at;

    fn hour(hour: u32) -> DateTime<Utc> {
        at(&format!("2026-11-29T{hour:02}:00:00Z"))
    }

    /// Turn `n` is the task run with id `n`; a person's turns use 900+.
    fn turn(run: u32, at_hour: u32, request: Option<&str>) -> TimelineTurn {
        TimelineTurn {
            run_id: Some(id(run)),
            request: request.map(str::to_owned),
            at: Some(hour(at_hour)),
        }
    }

    fn ask(run: u32, at_hour: u32) -> TimelineTurn {
        turn(run, at_hour, Some("Check deps."))
    }

    fn ran(n: u32, at_hour: u32, outcome: AutomationOutcome) -> AutomationRun {
        AutomationRun {
            id: id(n),
            task_run_id: Some(id(n)),
            outcome,
            scheduled_for: hour(at_hour),
            started_at: Some(hour(at_hour)),
            finished_at: Some(hour(at_hour)),
            ..run()
        }
    }

    fn reported(n: u32, at_hour: u32) -> AutomationRun {
        ran(n, at_hour, AutomationOutcome::Reported)
    }

    fn without(n: u32, at_hour: u32, outcome: AutomationOutcome) -> AutomationRun {
        AutomationRun {
            task_run_id: None,
            session_id: None,
            ..ran(n, at_hour, outcome)
        }
    }

    /// Blocks as short strings: what the reader sees, in order.
    fn arrange(turns: &[TimelineTurn], runs: &[AutomationRun], keep_open: &[u32]) -> Vec<String> {
        let keep_open = keep_open.iter().map(|n| id(*n)).collect();
        let name =
            |run: &AutomationRun| run.id.to_string().trim_start_matches(['0', '-']).to_owned();
        arrange_timeline(turns, runs, &keep_open)
            .iter()
            .map(|block| match block {
                TimelineBlock::Turns {
                    run, hide_request, ..
                } => format!(
                    "{}{}",
                    run.as_ref().map(name).unwrap_or_else(|| "person".into()),
                    if *hide_request { "-" } else { "" }
                ),
                TimelineBlock::Quiet { runs } => format!(
                    "quiet({})",
                    runs.iter()
                        .map(|quiet| name(&quiet.run))
                        .collect::<Vec<_>>()
                        .join(",")
                ),
                TimelineBlock::Failed { run } => format!("failed({})", name(run)),
            })
            .collect()
    }

    #[test]
    fn a_conversation_without_runs_stays_as_it_is() {
        assert_eq!(
            arrange(&[ask(901, 1), ask(902, 2)], &[], &[]),
            ["person", "person"]
        );
    }

    #[test]
    fn a_repeated_request_shows_once_and_again_when_it_was_edited() {
        assert_eq!(
            arrange(
                &[
                    turn(1, 1, Some("<context>\nhow to report\n</context>\n\nCheck.")),
                    turn(2, 2, Some("Check.")),
                    turn(3, 3, Some("Check twice.")),
                ],
                &[reported(1, 1), reported(2, 2), reported(3, 3)],
                &[],
            ),
            ["1", "2-", "3"]
        );
    }

    #[test]
    fn what_a_person_asked_is_never_hidden() {
        assert_eq!(
            arrange(
                &[turn(1, 1, Some("Check.")), turn(901, 2, Some("Check."))],
                &[reported(1, 1)],
                &[],
            ),
            ["1", "person"]
        );
    }

    #[test]
    fn consecutive_quiet_runs_fold_with_or_without_a_turn() {
        assert_eq!(
            arrange(
                &[ask(1, 1), ask(2, 2), ask(4, 4), ask(5, 5)],
                &[
                    reported(1, 1),
                    ran(2, 2, AutomationOutcome::NoReport),
                    without(3, 3, AutomationOutcome::SkippedPrecheck),
                    ran(4, 4, AutomationOutcome::NoReport),
                    reported(5, 5),
                ],
                &[],
            ),
            ["1", "quiet(2,3,4)", "5-"]
        );
    }

    #[test]
    fn the_request_stays_visible_when_only_a_folded_run_carried_it() {
        assert_eq!(
            arrange(
                &[ask(1, 1), ask(2, 2)],
                &[ran(1, 1, AutomationOutcome::NoReport), reported(2, 2)],
                &[],
            ),
            ["quiet(1)", "2"]
        );
    }

    #[test]
    fn a_run_the_reader_watched_does_not_fold() {
        assert_eq!(
            arrange(
                &[ask(1, 1)],
                &[ran(1, 1, AutomationOutcome::NoReport)],
                &[1]
            ),
            ["1"]
        );
    }

    #[test]
    fn runs_without_a_turn_are_placed_by_time_among_a_persons_turns_too() {
        assert_eq!(
            arrange(
                &[ask(1, 1), ask(901, 3)],
                &[
                    reported(1, 1),
                    without(2, 2, AutomationOutcome::Failed),
                    without(3, 4, AutomationOutcome::SkippedMissed),
                ],
                &[],
            ),
            ["1", "failed(2)", "person", "quiet(3)"]
        );
    }

    #[test]
    fn what_happened_before_the_loaded_history_is_left_out() {
        assert_eq!(
            arrange(
                &[ask(2, 5)],
                &[without(1, 1, AutomationOutcome::Failed), reported(2, 5)],
                &[],
            ),
            ["2"]
        );
        assert!(arrange(&[], &[without(1, 1, AutomationOutcome::Failed)], &[]).is_empty());
    }

    #[test]
    fn a_run_that_has_not_started_its_turn_is_left_out() {
        assert_eq!(
            arrange(
                &[ask(1, 1)],
                &[reported(1, 1), without(2, 2, AutomationOutcome::Running)],
                &[],
            ),
            ["1"]
        );
    }

    #[test]
    fn the_parts_of_one_run_stay_together() {
        let turns = [
            TimelineTurn {
                run_id: Some(id(1)),
                request: None,
                at: None,
            },
            turn(1, 1, Some("Check.")),
        ];
        assert_eq!(
            arrange_timeline(&turns, &[reported(1, 1)], &HashSet::new()).len(),
            1
        );
    }

    #[test]
    fn a_session_takes_its_own_runs_oldest_first_with_those_that_reached_none() {
        let mine = AutomationRun {
            id: id(11),
            session_id: Some(id(101)),
            ..run()
        };
        let other = AutomationRun {
            id: id(12),
            session_id: Some(id(102)),
            ..run()
        };
        let skipped = without(13, 1, AutomationOutcome::SkippedMissed);
        // Newest first, as the detail route sends them.
        let runs = [mine.clone(), other, skipped.clone()];
        let ids = |runs: Vec<AutomationRun>| runs.iter().map(|run| run.id).collect::<Vec<_>>();
        assert_eq!(
            ids(session_timeline_runs(&automation(), &runs, id(101))),
            vec![skipped.id, mine.id]
        );
        let mut fresh_each_run = automation();
        fresh_each_run.reuse_session = false;
        fresh_each_run.session_id = None;
        assert_eq!(
            ids(session_timeline_runs(
                &fresh_each_run,
                &[mine.clone(), skipped],
                id(101)
            )),
            vec![mine.id]
        );
    }
}
