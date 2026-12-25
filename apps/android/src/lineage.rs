//! A session's References as a line of descent: where it came from above it,
//! what continued it and what it delegated below it (finished delegations
//! folded as on the session list), then what it uses and what refers to it.
use crate::store::Store;
use chrono::{DateTime, Utc};
use ios::screens::sessions::layout::{fold_finished, recent_time, RunState};
use ios::services::composer::AgentKind;
use ios::services::conversation::Relation;
use ios::services::sessions::SessionSummary;

/// One session on the line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub id: String,
    pub title: String,
    /// None for the session the sheet belongs to.
    pub relation: Option<Relation>,
    pub state: RunState,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lineage {
    /// The sessions this one was delegated by or continues.
    pub upstream: Vec<Node>,
    pub current: Node,
    /// The sessions that continue it, then those it delegated to.
    pub downstream: Vec<Node>,
    /// Finished delegations behind "N more delegated".
    pub folded: usize,
    pub uses: Vec<Node>,
    pub referenced_by: Vec<Node>,
    /// Every counterpart.
    pub total: usize,
}

fn agent_name(session: &SessionSummary) -> String {
    session
        .last_executor
        .clone()
        .map(|raw| AgentKind(raw).display_name())
        .unwrap_or_else(|| session.agent.display_name())
}

fn node(relation: Relation, session: &SessionSummary, now: DateTime<Utc>) -> Node {
    let state = RunState::of(session);
    let detail = match relation {
        Relation::ContinuedFrom | Relation::ContinuedIn => format!(
            "{} · {}",
            agent_name(session),
            recent_time(session.created_at, now)
        ),
        Relation::DelegatedTo | Relation::DelegatedFrom => {
            format!("{} · {}", agent_name(session), state.label())
        }
        Relation::Uses | Relation::ReferencedBy => relation.label().to_owned(),
    };
    Node {
        id: session.id.clone(),
        title: session.display_title().to_owned(),
        relation: Some(relation),
        state,
        detail,
    }
}

/// Waiting first, then at work, then the latest finished.
fn delegation_rank(node: &(Node, DateTime<Utc>)) -> (u8, std::cmp::Reverse<DateTime<Utc>>) {
    let rank = match node.0.state {
        RunState::NeedsInput => 0,
        RunState::Running => 1,
        _ => 2,
    };
    (rank, std::cmp::Reverse(node.1))
}

pub fn lineage(store: &Store, id: &str, unfolded: bool, now: DateTime<Utc>) -> Option<Lineage> {
    let session = store.session(id)?;
    let related = store.relations(id);
    let of = |wanted: &[Relation]| -> Vec<(Node, DateTime<Utc>)> {
        related
            .iter()
            .filter(|(relation, _)| wanted.contains(relation))
            .map(|(relation, s)| (node(*relation, s, now), s.updated_at))
            .collect()
    };
    let strip = |nodes: Vec<(Node, DateTime<Utc>)>| nodes.into_iter().map(|(n, _)| n).collect();
    let mut delegated = of(&[Relation::DelegatedTo]);
    delegated.sort_by_key(delegation_rank);
    let shown = fold_finished(
        &delegated
            .iter()
            .map(|(n, _)| n.state.is_finished())
            .collect::<Vec<_>>(),
    );
    let folded = if unfolded {
        0
    } else {
        shown.iter().filter(|shown| !**shown).count()
    };
    let mut downstream: Vec<Node> = strip(of(&[Relation::ContinuedIn]));
    downstream.extend(
        delegated
            .into_iter()
            .zip(shown)
            .filter(|(_, shown)| unfolded || *shown)
            .map(|((n, _), _)| n),
    );
    Some(Lineage {
        upstream: strip(of(&[Relation::DelegatedFrom, Relation::ContinuedFrom])),
        current: Node {
            id: session.id.clone(),
            title: session.display_title().to_owned(),
            relation: None,
            state: RunState::of(session),
            detail: format!("This session · {}", agent_name(session)),
        },
        downstream,
        folded,
        uses: strip(of(&[Relation::Uses])),
        referenced_by: strip(of(&[Relation::ReferencedBy])),
        total: related.len(),
    })
}

/// `Delegated 4 sessions`
pub fn delegated_heading(count: usize) -> String {
    format!(
        "Delegated {count} {}",
        if count == 1 { "session" } else { "sessions" }
    )
}

/// `1 session`, `17 sessions`
pub fn sessions_count(count: usize) -> String {
    format!(
        "{count} {}",
        if count == 1 { "session" } else { "sessions" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-24T18:58:00+09:00")
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn continuations_lead_and_finished_delegations_fold() {
        let store = fixture::store(now());
        let line = lineage(&store, fixture::BUSINESS, false, now()).unwrap();
        assert!(line.upstream.is_empty());
        assert_eq!(line.current.detail, "This session · Antigravity");
        let relations: Vec<_> = line.downstream.iter().map(|n| n.relation).collect();
        assert_eq!(relations[0], Some(Relation::ContinuedIn));
        assert_eq!(line.downstream.len(), 1 + 4);
        assert_eq!(line.downstream[1].detail, "Codex · Done");
        assert_eq!(line.folded, 13);
        assert_eq!(line.uses.len(), 1);
        assert_eq!(line.referenced_by.len(), 17);
        assert_eq!(line.total, 36);

        let open = lineage(&store, fixture::BUSINESS, true, now()).unwrap();
        assert_eq!((open.downstream.len(), open.folded), (18, 0));
    }

    #[test]
    fn delegations_waiting_on_the_user_come_first() {
        let store = fixture::store(now());
        let line = lineage(&store, fixture::HANDOFF, false, now()).unwrap();
        assert_eq!(line.downstream[0].id, fixture::STG_WEB);
        assert_eq!(line.downstream[0].state, RunState::NeedsInput);
        assert_eq!(line.folded, 0);
    }

    #[test]
    fn a_delegated_session_names_its_delegator_above_it() {
        let store = fixture::store(now());
        let line = lineage(&store, fixture::STG_WEB, false, now()).unwrap();
        assert_eq!(line.upstream[0].relation, Some(Relation::DelegatedFrom));
        assert_eq!(line.upstream[0].id, fixture::HANDOFF);
    }

    #[test]
    fn counts_read_in_the_singular_and_plural() {
        assert_eq!(delegated_heading(1), "Delegated 1 session");
        assert_eq!(delegated_heading(4), "Delegated 4 sessions");
        assert_eq!(sessions_count(17), "17 sessions");
    }
}
