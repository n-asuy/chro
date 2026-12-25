//! What the phone holds: the sessions, the questions they wait on, their
//! conversations and the edges between them. The lists, the Inbox and the
//! relations are read through the rules the iPhone app uses.
use chrono::{DateTime, Utc};
use ios::screens::session::question_flow::QuestionFlow;
use ios::screens::sessions::attention::{
    session_inbox_state, InboxItem, InboxSections, InboxState,
};
use ios::screens::sessions::layout::{
    LayoutInput, Nesting, RunState, SessionGroup, SessionListLayout, StatusMarker,
};
use ios::services::conversation::{AnswerPair, ApprovalResponse, Relation};
use ios::services::projects::ProjectSummary;
use ios::services::sessions::SessionSummary;
use ios::services::ui_state::{ChatOrder, SessionGroupMode, SessionSortMode, SidebarFilters};
use std::collections::{BTreeSet, HashMap, HashSet};

/// A question a session is blocked on, and when it gives up waiting.
#[derive(Clone, Debug, PartialEq)]
pub struct Waiting {
    pub flow: QuestionFlow,
    pub timeout_at: DateTime<Utc>,
}

/// One event of a conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Prompt(String),
    Reply(String),
    /// The sessions a turn delegated to.
    Delegated(Vec<String>),
}

/// How a session's delegated sessions stand.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DelegationCounts {
    pub waiting: usize,
    pub working: usize,
    pub total: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Store {
    pub sessions: Vec<SessionSummary>,
    pub projects: Vec<ProjectSummary>,
    /// When each session was last opened: its read watermark.
    pub viewed: HashMap<String, DateTime<Utc>>,
    pub waiting: HashMap<String, Waiting>,
    pub conversations: HashMap<String, Vec<Entry>>,
    /// `(user, used)`: a session that read another one's work.
    pub uses: Vec<(String, String)>,
}

impl Store {
    pub fn session(&self, id: &str) -> Option<&SessionSummary> {
        self.sessions.iter().find(|s| s.id == id)
    }

    fn session_mut(&mut self, id: &str) -> Option<&mut SessionSummary> {
        self.sessions.iter_mut().find(|s| s.id == id)
    }

    pub fn project_name(&self, id: &str) -> Option<&str> {
        self.projects
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.name.as_str())
    }

    /// The Sessions tab: every session by day, delegations nested.
    pub fn session_groups(
        &self,
        collapsed: &HashSet<String>,
        unfolded: &HashSet<String>,
        now: DateTime<Utc>,
    ) -> Vec<SessionGroup> {
        SessionListLayout::build(LayoutInput {
            sessions: &self.sessions,
            open_projects: &self.projects,
            scratch_project_ids: &BTreeSet::new(),
            pins: &HashMap::new(),
            viewed_at: &self.viewed,
            quiet_session_ids: &HashSet::new(),
            sort_mode: SessionSortMode::Recent,
            group_mode: SessionGroupMode::Date,
            chat_order: ChatOrder::default(),
            filters: &SidebarFilters::default(),
            nesting: Some(Nesting {
                collapsed,
                unfolded,
            }),
            now,
        })
        .groups
    }

    /// Unread: a finished run the user has not opened since.
    pub fn is_unread(&self, session: &SessionSummary) -> bool {
        matches!(
            StatusMarker::derive(session, self.viewed.get(&session.id).copied(), false),
            Some(StatusMarker::CompletedUnread | StatusMarker::FailedUnread)
        )
    }

    /// The Inbox: questions first (the one that times out first leads), then
    /// unread results, newest first.
    pub fn inbox(&self) -> InboxSections {
        let items = self
            .sessions
            .iter()
            .filter_map(|session| {
                let state =
                    session_inbox_state(session, self.viewed.get(&session.id).copied(), false)?;
                Some(InboxItem {
                    id: session.id.clone(),
                    state,
                    updated_at: session.updated_at,
                })
            })
            .collect();
        let mut sections = InboxSections::of(items);
        sections.waiting.sort_by_key(|item| {
            let timeout_at = self.waiting.get(&item.id).map(|w| w.timeout_at);
            (timeout_at.is_none(), timeout_at)
        });
        sections
    }

    /// The Inbox destination's badge: sessions waiting on the user.
    pub fn waiting_count(&self) -> usize {
        self.inbox()
            .waiting
            .iter()
            .filter(|item| item.state == InboxState::Waiting)
            .count()
    }

    /// The sessions `id` delegated to, newest first.
    pub fn delegated(&self, id: &str) -> Vec<&SessionSummary> {
        let mut kids: Vec<&SessionSummary> = self
            .sessions
            .iter()
            .filter(|s| s.delegated_from_id.as_deref() == Some(id))
            .collect();
        kids.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
        kids
    }

    pub fn delegation_counts(&self, id: &str) -> DelegationCounts {
        self.delegated(id)
            .into_iter()
            .fold(DelegationCounts::default(), |mut counts, kid| {
                counts.total += 1;
                match RunState::of(kid) {
                    RunState::NeedsInput => counts.waiting += 1,
                    RunState::Running => counts.working += 1,
                    _ => {}
                }
                counts
            })
    }

    /// Every session `id` relates to, under its strongest relation.
    pub fn relations(&self, id: &str) -> Vec<(Relation, &SessionSummary)> {
        let Some(session) = self.session(id) else {
            return Vec::new();
        };
        let uses = |user: &str, used: &str| self.uses.iter().any(|(u, v)| u == user && v == used);
        let mut related: HashMap<&str, (Relation, &SessionSummary)> = HashMap::new();
        for other in self.sessions.iter().filter(|other| other.id != id) {
            let edges = [
                (
                    other.delegated_from_id.as_deref() == Some(id),
                    Relation::DelegatedTo,
                ),
                (
                    session.delegated_from_id.as_deref() == Some(other.id.as_str()),
                    Relation::DelegatedFrom,
                ),
                (
                    session.forked_from_title.is_some() && session.forked_from_title == other.title,
                    Relation::ContinuedFrom,
                ),
                (
                    other.forked_from_title.is_some() && other.forked_from_title == session.title,
                    Relation::ContinuedIn,
                ),
                (uses(id, &other.id), Relation::Uses),
                (uses(&other.id, id), Relation::ReferencedBy),
            ];
            for (_, relation) in edges.into_iter().filter(|(applies, _)| *applies) {
                related
                    .entry(other.id.as_str())
                    .and_modify(|entry| entry.0 = entry.0.min(relation))
                    .or_insert((relation, other));
            }
        }
        let mut related: Vec<_> = related.into_values().collect();
        related.sort_by_key(|(relation, s)| (*relation, std::cmp::Reverse(s.updated_at)));
        related
    }

    pub fn entries(&self, id: &str) -> Vec<Entry> {
        self.conversations.get(id).cloned().unwrap_or_default()
    }

    /// Opening a session reads its result.
    pub fn mark_viewed(&mut self, id: &str, now: DateTime<Utc>) {
        self.viewed.insert(id.to_owned(), now);
    }

    /// Moves a session's question on; an answer it settles resumes the run.
    pub fn step(
        &mut self,
        id: &str,
        step: impl FnOnce(&mut QuestionFlow) -> Option<ApprovalResponse>,
    ) -> Option<ApprovalResponse> {
        let response = step(&mut self.waiting.get_mut(id)?.flow)?;
        self.waiting.remove(id);
        if let Some(session) = self.session_mut(id) {
            session.awaiting_input = false;
            session.is_running = true;
            session.status = "in_progress".into();
        }
        self.conversations
            .entry(id.to_owned())
            .or_default()
            .push(Entry::Prompt(answer_text(&response)));
        Some(response)
    }

    /// A reply typed or picked from the question's notification: one of the
    /// options by its label, else a free answer.
    pub fn answer(&mut self, id: &str, reply: &str) -> Option<ApprovalResponse> {
        let reply = reply.trim().to_owned();
        if reply.is_empty() {
            return None;
        }
        self.step(id, |flow| {
            let picked = flow
                .current()
                .options
                .iter()
                .position(|option| option.shown().0 == reply);
            match picked {
                Some(option) => flow.pick(option),
                None => {
                    flow.set_other_text(reply);
                    flow.confirm()
                }
            }
        })
    }

    /// Stops the session's run; it ends cancelled.
    pub fn stop(&mut self, id: &str) {
        if let Some(session) = self.session_mut(id).filter(|s| s.is_running) {
            session.is_running = false;
            session.status = "cancelled".into();
        }
    }

    /// A message from the composer, kept with the conversation.
    pub fn send(&mut self, id: &str, text: &str) -> bool {
        let text = text.trim();
        if text.is_empty() {
            return false;
        }
        self.conversations
            .entry(id.to_owned())
            .or_default()
            .push(Entry::Prompt(text.to_owned()));
        true
    }
}

/// The answers as the conversation shows them: one line per question.
pub fn answer_text(response: &ApprovalResponse) -> String {
    match response {
        ApprovalResponse::Answered(pairs) => pairs
            .iter()
            .map(|AnswerPair { answer, .. }| answer.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        ApprovalResponse::Skipped => "Skipped".to_owned(),
        ApprovalResponse::Mcp(_) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    fn workspace() -> (Store, DateTime<Utc>) {
        let now = DateTime::parse_from_rfc3339("2026-12-24T18:52:00+09:00")
            .unwrap()
            .with_timezone(&Utc);
        (fixture::store(now), now)
    }

    #[test]
    fn the_inbox_leads_with_the_question_that_times_out_first() {
        let (store, _) = workspace();
        let inbox = store.inbox();
        let waiting: Vec<&str> = inbox.waiting.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(waiting, [fixture::STG_WEB, fixture::HANDOFF]);
        assert_eq!(store.waiting_count(), 2);
        assert_eq!(inbox.unread.len(), 3);
    }

    #[test]
    fn delegation_counts_follow_the_delegated_sessions() {
        let (store, _) = workspace();
        assert_eq!(
            store.delegation_counts(fixture::HANDOFF),
            DelegationCounts {
                waiting: 1,
                working: 3,
                total: 4
            }
        );
    }

    #[test]
    fn relations_name_each_counterpart_once_under_its_strongest_relation() {
        let (store, _) = workspace();
        let relations = store.relations(fixture::BUSINESS);
        let count = |relation| relations.iter().filter(|(r, _)| *r == relation).count();
        assert_eq!(count(Relation::DelegatedTo), 17);
        assert_eq!(count(Relation::ContinuedIn), 1);
        assert_eq!(count(Relation::Uses), 1);
        assert_eq!(count(Relation::ReferencedBy), 17);
        let strategy = store.relations(fixture::STRATEGY);
        assert_eq!(strategy[0].0, Relation::ContinuedFrom);
    }

    #[test]
    fn picking_an_option_answers_and_resumes_the_session() {
        let (mut store, _) = workspace();
        store.step(fixture::STG_WEB, |flow| {
            flow.choose(0);
            None
        });
        assert!(store.session(fixture::STG_WEB).unwrap().awaiting_input);
        let response = store.step(fixture::STG_WEB, QuestionFlow::confirm);
        assert!(matches!(response, Some(ApprovalResponse::Answered(_))));
        let session = store.session(fixture::STG_WEB).unwrap();
        assert!(!session.awaiting_input && session.is_running);
        assert!(!store.waiting.contains_key(fixture::STG_WEB));
        assert_eq!(store.waiting_count(), 1);
    }

    #[test]
    fn a_notification_reply_matches_an_option_or_answers_freely() {
        let (mut store, _) = workspace();
        let label = store.waiting[fixture::STG_WEB].flow.current().options[1]
            .shown()
            .0
            .to_owned();
        let Some(ApprovalResponse::Answered(pairs)) = store.answer(fixture::STG_WEB, &label) else {
            panic!("the option answers the question");
        };
        assert_eq!(pairs[0].answer, label);

        let (mut store, _) = workspace();
        let Some(ApprovalResponse::Answered(pairs)) = store.answer(fixture::STG_WEB, " later ")
        else {
            panic!("free text answers the question");
        };
        assert_eq!(pairs[0].answer, "later");
        assert_eq!(store.answer(fixture::STG_WEB, "again"), None);
    }

    #[test]
    fn a_multi_question_flow_resumes_only_once_every_question_settles() {
        let (mut store, _) = workspace();
        assert_eq!(store.step(fixture::HANDOFF, |f| f.pick(0)), None);
        assert_eq!(store.step(fixture::HANDOFF, |f| f.pick(0)), None);
        assert!(store.step(fixture::HANDOFF, QuestionFlow::skip).is_some());
        assert!(!store.session(fixture::HANDOFF).unwrap().awaiting_input);
    }

    #[test]
    fn opening_a_result_reads_it() {
        let (mut store, now) = workspace();
        let id = store.inbox().unread[0].id.clone();
        store.mark_viewed(&id, now);
        assert_eq!(store.inbox().unread.len(), 2);
    }

    #[test]
    fn the_sessions_tab_nests_delegations_and_folds_finished_ones() {
        let (store, now) = workspace();
        let groups = store.session_groups(&HashSet::new(), &HashSet::new(), now);
        assert_eq!(groups[0].title.as_deref(), Some("Today"));
        let rows = &groups[0].rows;
        let business = rows
            .iter()
            .position(|r| r.id() == fixture::BUSINESS)
            .unwrap();
        let nested: Vec<_> = rows[business + 1..]
            .iter()
            .take_while(|r| r.depth == 1)
            .collect();
        assert_eq!(nested.len(), 4);
        let tail = &nested.last().unwrap().tails[0];
        assert_eq!(tail.folded.map(|(count, _)| count), Some(13));
    }

    #[test]
    fn stopping_ends_a_running_session_cancelled() {
        let (mut store, _) = workspace();
        store.stop(fixture::MOCKUP);
        let session = store.session(fixture::MOCKUP).unwrap();
        assert_eq!(RunState::of(session), RunState::Cancelled);
        store.stop(fixture::BETA_PMO);
        assert_eq!(
            store.session(fixture::BETA_PMO).unwrap().status,
            "completed"
        );
    }

    #[test]
    fn after_midnight_the_days_sessions_still_nest_under_today() {
        use chrono::{Local, TimeZone};
        let midnight = Local::now().date_naive().and_hms_opt(0, 30, 0).unwrap();
        let now = Local
            .from_local_datetime(&midnight)
            .earliest()
            .unwrap()
            .with_timezone(&Utc);
        let store = fixture::store(now);
        let groups = store.session_groups(&HashSet::new(), &HashSet::new(), now);
        assert_eq!(groups[0].title.as_deref(), Some("Today"));
        let business = groups[0]
            .rows
            .iter()
            .find(|r| r.id() == fixture::BUSINESS)
            .unwrap();
        assert_eq!(business.descendant_count, 17);
    }

    #[test]
    fn sending_keeps_the_message_and_ignores_blank_text() {
        let (mut store, _) = workspace();
        assert!(!store.send(fixture::HANDOFF, "  "));
        assert!(store.send(fixture::HANDOFF, "next"));
        assert_eq!(
            store.entries(fixture::HANDOFF).last(),
            Some(&Entry::Prompt("next".into()))
        );
    }
}
