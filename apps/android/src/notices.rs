//! What the system notifications show: one ongoing update per session whose
//! delegations are at work or wait on the user, one notification per question
//! (its options offered as replies when they need no explanation), and one per
//! unread result.
use crate::store::Store;
use chrono::{DateTime, Utc};
use ios::screens::sessions::layout::RunState;
use ios::screens::sessions::list::needs_you;
use ios::screens::system::run_notifications::RunAlertKind;
use ios::services::conversation::time_left;

/// Delegated work in progress: an ongoing Live Update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    pub session_id: String,
    pub session_title: String,
    pub title: String,
    pub text: String,
    /// The status bar chip's short text.
    pub chip: String,
    /// Finished delegations out of all of them.
    pub done: usize,
    pub total: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionNotice {
    pub session_id: String,
    pub title: String,
    /// `Question · 57 min left`
    pub heading: String,
    pub question: String,
    /// Replies offered in place; empty when the question needs the app.
    pub choices: Vec<String>,
    pub timeout_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultNotice {
    pub session_id: String,
    pub title: String,
    pub text: String,
    pub at: DateTime<Utc>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notices {
    pub progress: Vec<Progress>,
    pub questions: Vec<QuestionNotice>,
    pub results: Vec<ResultNotice>,
}

/// `1 needs you · 3 working`
fn progress_title(waiting: usize, working: usize) -> String {
    [
        (waiting > 0).then(|| needs_you(waiting)),
        (working > 0).then(|| format!("{working} working")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

pub fn notices(store: &Store, now: DateTime<Utc>) -> Notices {
    let progress = store
        .sessions
        .iter()
        .filter_map(|session| {
            let counts = store.delegation_counts(&session.id);
            if counts.waiting + counts.working == 0 {
                return None;
            }
            let kids = store.delegated(&session.id);
            let text = match kids
                .iter()
                .find(|kid| RunState::of(kid) == RunState::NeedsInput)
            {
                Some(kid) => format!(
                    "{} · {}",
                    kid.display_title(),
                    RunAlertKind::InputNeeded.title()
                ),
                None => format!("{} working", counts.working),
            };
            Some(Progress {
                session_id: session.id.clone(),
                session_title: session.display_title().to_owned(),
                title: progress_title(counts.waiting, counts.working),
                text,
                chip: if counts.waiting > 0 {
                    needs_you(counts.waiting)
                } else {
                    format!("{} working", counts.working)
                },
                done: counts.total - counts.waiting - counts.working,
                total: counts.total,
            })
        })
        .collect();
    let questions = store
        .inbox()
        .waiting
        .iter()
        .filter_map(|item| {
            let session = store.session(&item.id)?;
            let waiting = store.waiting.get(&item.id)?;
            let flow = &waiting.flow;
            let label = match flow.total() {
                1 => "Question".to_owned(),
                _ => flow.heading(),
            };
            Some(QuestionNotice {
                session_id: session.id.clone(),
                title: session.display_title().to_owned(),
                heading: format!("{label} · {}", time_left(waiting.timeout_at, now)),
                question: flow.current().question.clone(),
                choices: if flow.is_plain() {
                    flow.current()
                        .options
                        .iter()
                        .map(|option| option.shown().0.to_owned())
                        .collect()
                } else {
                    Vec::new()
                },
                timeout_at: waiting.timeout_at,
            })
        })
        .collect();
    let results = store
        .inbox()
        .unread
        .iter()
        .filter_map(|item| {
            let session = store.session(&item.id)?;
            let kind = if session.status == "failed" {
                RunAlertKind::Failed
            } else {
                RunAlertKind::Completed
            };
            Some(ResultNotice {
                session_id: session.id.clone(),
                title: session.display_title().to_owned(),
                text: session
                    .summary
                    .clone()
                    .unwrap_or_else(|| kind.title().to_owned()),
                at: session.updated_at,
            })
        })
        .collect();
    Notices {
        progress,
        questions,
        results,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-24T18:52:00+09:00")
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn delegated_work_reads_as_one_ongoing_update() {
        let store = fixture::store(now());
        let notices = notices(&store, now());
        assert_eq!(notices.progress.len(), 1);
        let progress = &notices.progress[0];
        assert_eq!(progress.session_title, "PMO引き継ぎ依頼");
        assert_eq!(progress.title, "1 needs you · 3 working");
        assert_eq!(progress.chip, "1 needs you");
        assert_eq!(
            progress.text,
            "STG 管理 Web の未実行テストの続行 · Waiting for your answer"
        );
    }

    #[test]
    fn a_plain_question_offers_its_options_as_replies() {
        let store = fixture::store(now());
        let notices = notices(&store, now());
        let first = &notices.questions[0];
        assert_eq!(first.session_id, fixture::STG_WEB);
        assert_eq!(first.heading, "Question · 57 min left");
        assert_eq!(first.choices.len(), 2);
        let second = &notices.questions[1];
        assert_eq!(second.heading, "3 questions · 58 min left");
        assert!(second.choices.is_empty());
    }

    #[test]
    fn answering_retires_the_question_and_updates_the_progress() {
        let mut store = fixture::store(now());
        store.answer(fixture::STG_WEB, "later");
        let notices = notices(&store, now());
        assert_eq!(notices.questions.len(), 1);
        assert_eq!(notices.progress[0].title, "4 working");
        assert_eq!(notices.results.len(), 3);
    }

    #[test]
    fn summaries_are_the_results_text() {
        let store = fixture::store(now());
        let notices = notices(&store, now());
        let dev = notices
            .results
            .iter()
            .find(|r| r.title == "開発PMO")
            .unwrap();
        assert!(dev.text.starts_with("表UI"));
    }
}
