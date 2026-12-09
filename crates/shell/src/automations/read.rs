//! Handing the user's reads to the server: once every session an unread
//! automation reported into was viewed after that report, its runs are
//! marked read, so other surfaces (the phone) stop showing them as new.

use backend_protocol::{Automation, AutomationId, AutomationOutcome, AutomationRun, TaskId};
use chrono::{DateTime, Utc};

/// One automation whose unread runs have all been seen. `key` names those
/// runs, so each set of reads is sent once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReadMark {
    pub(crate) automation_id: AutomationId,
    pub(crate) key: String,
}

pub(crate) fn automations_to_mark_read(
    automations: &[Automation],
    session_runs: &[AutomationRun],
    viewed_at: impl Fn(TaskId) -> Option<DateTime<Utc>>,
) -> Vec<ReadMark> {
    let mut marks = Vec::new();
    for automation in automations.iter().filter(|automation| automation.unread) {
        let pending: Vec<&AutomationRun> = session_runs
            .iter()
            .filter(|run| {
                run.automation_id == automation.id
                    && run.read_at.is_none()
                    && run.outcome != AutomationOutcome::Running
            })
            .collect();
        if pending.is_empty() {
            continue;
        }
        let seen = pending.iter().all(|run| {
            let finished = run
                .finished_at
                .or(run.started_at)
                .unwrap_or(run.scheduled_for);
            run.session_id
                .and_then(&viewed_at)
                .is_some_and(|viewed| viewed >= finished)
        });
        if !seen {
            continue;
        }
        let mut runs: Vec<String> = pending.iter().map(|run| run.id.to_string()).collect();
        runs.sort();
        marks.push(ReadMark {
            automation_id: automation.id,
            key: format!("{}:{}", automation.id, runs.join(",")),
        });
    }
    marks
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::super::list::tests::{automation, id, run};
    use super::*;
    use crate::automations::format::tests::at;

    fn report() -> AutomationRun {
        AutomationRun {
            session_id: Some(id(11)),
            finished_at: Some(at("2026-11-29T00:03:00Z")),
            ..run()
        }
    }

    fn viewed(pairs: &[(u32, &str)]) -> HashMap<TaskId, DateTime<Utc>> {
        pairs
            .iter()
            .map(|(session, when)| (id(*session), at(when)))
            .collect()
    }

    fn marks(
        automations: &[Automation],
        runs: &[AutomationRun],
        seen: &HashMap<TaskId, DateTime<Utc>>,
    ) -> Vec<ReadMark> {
        automations_to_mark_read(automations, runs, |session| seen.get(&session).copied())
    }

    #[test]
    fn a_report_is_marked_read_once_its_session_was_viewed_after_it() {
        let marked = marks(
            &[automation()],
            &[report()],
            &viewed(&[(11, "2026-11-29T00:04:00Z")]),
        );
        assert_eq!(
            marked,
            vec![ReadMark {
                automation_id: automation().id,
                key: format!("{}:{}", automation().id, run().id),
            }]
        );
    }

    #[test]
    fn a_skip_as_the_latest_occurrence_does_not_hold_the_read_back() {
        let mut skipped = automation();
        skipped.last_run = Some(AutomationRun {
            id: id(902),
            outcome: AutomationOutcome::SkippedMissed,
            session_id: None,
            ..run()
        });
        assert_eq!(
            marks(
                &[skipped],
                &[report()],
                &viewed(&[(11, "2026-11-29T00:04:00Z")])
            )
            .len(),
            1
        );
    }

    #[test]
    fn it_waits_while_a_session_with_a_report_is_unseen() {
        assert!(marks(
            &[automation()],
            &[report()],
            &viewed(&[(11, "2026-11-29T00:02:00Z")])
        )
        .is_empty());
        let other = AutomationRun {
            id: id(902),
            session_id: Some(id(12)),
            ..run()
        };
        assert!(marks(
            &[automation()],
            &[report(), other],
            &viewed(&[(11, "2026-12-01T00:00:00Z")])
        )
        .is_empty());
    }

    #[test]
    fn read_automations_and_runs_already_read_are_left_alone() {
        let seen = viewed(&[(11, "2026-12-01T00:00:00Z")]);
        let mut read = automation();
        read.unread = false;
        assert!(marks(&[read], &[report()], &seen).is_empty());
        let already = AutomationRun {
            read_at: Some(at("2026-11-30T00:00:00Z")),
            ..report()
        };
        assert!(marks(&[automation()], &[already], &seen).is_empty());
    }
}
