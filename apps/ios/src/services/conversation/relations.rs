//! How a session's context-ref edges read from its side: one row per
//! counterpart under the strongest relation it has.
use super::model::{ForkPoint, Reference, Relation};
use chrono::{DateTime, Utc};
use server_contract::TaskContextRef;

/// One counterpart session and how it relates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Related {
    pub session_id: String,
    pub relation: Relation,
    pub since: DateTime<Utc>,
    pub fork: Option<ForkPoint>,
}

/// The counterpart of an edge the session wrote or one that names it.
fn counterpart(edge: &TaskContextRef, inbound: bool) -> Option<String> {
    if inbound {
        return Some(edge.task_id.to_string());
    }
    edge.target_task_id.map(|id| id.to_string())
}

/// The sessions the edges name, in the order they first appear.
pub fn counterparts(
    session_id: &str,
    outgoing: &[TaskContextRef],
    incoming: &[TaskContextRef],
) -> Vec<String> {
    let mut ids = Vec::new();
    let named = outgoing
        .iter()
        .filter_map(|edge| counterpart(edge, false))
        .chain(incoming.iter().filter_map(|edge| counterpart(edge, true)));
    for id in named {
        if id != session_id && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// One row per counterpart. `parent_of` names the session that delegates a
/// counterpart now: a report stays with the session that received it, so
/// after a transfer it alone does not make that session the delegator.
pub fn related(
    session_id: &str,
    outgoing: &[TaskContextRef],
    incoming: &[TaskContextRef],
    parent_of: impl Fn(&str) -> Option<String>,
) -> Vec<Related> {
    // A transfer rewrites the `delegate` edge, so it names the current delegator.
    let own_parent = outgoing
        .iter()
        .find(|edge| edge.kind == "delegate")
        .and_then(|edge| counterpart(edge, false));
    let relation = |edge: &TaskContextRef, inbound: bool, other: &str| {
        Some(match (edge.kind.as_str(), inbound) {
            ("delegate", false) => Relation::DelegatedFrom,
            ("delegate", true) => Relation::DelegatedTo,
            ("handoff", false) => match parent_of(other) {
                Some(parent) if parent == session_id => Relation::DelegatedTo,
                Some(_) => return None,
                None => Relation::Uses,
            },
            ("handoff", true) => match &own_parent {
                Some(parent) if parent == other => Relation::DelegatedFrom,
                Some(_) => return None,
                None => Relation::ReferencedBy,
            },
            ("fork", false) => Relation::ContinuedFrom,
            ("fork", true) => Relation::ContinuedIn,
            (_, false) => Relation::Uses,
            (_, true) => Relation::ReferencedBy,
        })
    };
    let mut rows: Vec<Related> = Vec::new();
    let edges = outgoing
        .iter()
        .map(|edge| (edge, false))
        .chain(incoming.iter().map(|edge| (edge, true)));
    for (edge, inbound) in edges {
        let Some(other) = counterpart(edge, inbound).filter(|id| id != session_id) else {
            continue;
        };
        let Some(relation) = relation(edge, inbound, &other) else {
            continue;
        };
        let row = Related {
            session_id: other,
            relation,
            since: edge.created_at,
            fork: fork_point(edge),
        };
        match rows.iter_mut().find(|r| r.session_id == row.session_id) {
            None => rows.push(row),
            Some(known) if row.relation < known.relation => *known = row,
            Some(known) if row.relation == known.relation => {
                known.since = known.since.min(row.since);
            }
            Some(_) => {}
        }
    }
    rows
}

/// The files and directories the session names, each once.
pub fn paths(outgoing: &[TaskContextRef]) -> Vec<Reference> {
    let mut paths = Vec::new();
    for edge in outgoing.iter().filter(|e| e.target_task_id.is_none()) {
        let Some(path) = edge.path.as_deref().filter(|p| !p.trim().is_empty()) else {
            continue;
        };
        let reference = Reference::Path {
            path: path.to_owned(),
            is_directory: edge.kind == "directory",
            relation: Relation::Uses,
        };
        if !paths.contains(&reference) {
            paths.push(reference);
        }
    }
    paths
}

/// Where a `fork` edge branched off its source.
pub fn fork_point(edge: &TaskContextRef) -> Option<ForkPoint> {
    #[derive(serde::Deserialize)]
    struct Anchor {
        run_id: String,
        commit: Option<String>,
    }
    if edge.kind != "fork" {
        return None;
    }
    let anchor: Anchor = serde_json::from_str(edge.metadata_json.as_deref()?).ok()?;
    Some(ForkPoint {
        run_id: anchor.run_id,
        commit: anchor.commit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use server_contract::TaskId;
    use uuid::Uuid;

    fn id(n: u128) -> String {
        Uuid::from_u128(n).to_string()
    }

    fn edge(kind: &str, from: u128, to: u128, minute: i64) -> TaskContextRef {
        let at = DateTime::from_timestamp(minute * 60, 0).unwrap();
        TaskContextRef {
            id: Uuid::from_u128(from * 1000 + to),
            task_id: TaskId::from_uuid(Uuid::from_u128(from)),
            task_session_id: None,
            task_run_id: None,
            kind: kind.into(),
            target_task_id: Some(TaskId::from_uuid(Uuid::from_u128(to))),
            target_session_id: None,
            path: None,
            branch: None,
            mode: "link".into(),
            label: None,
            metadata_json: None,
            sort_order: 0,
            created_at: at,
            updated_at: at,
        }
    }

    fn relations(rows: &[Related]) -> Vec<(String, Relation)> {
        rows.iter()
            .map(|r| (r.session_id.clone(), r.relation))
            .collect()
    }

    #[test]
    fn a_counterpart_shows_once_under_its_strongest_relation_since_the_delegation() {
        // Session 1 delegated 2, which reported back and is also referenced;
        // it continues 3 and was continued in 4.
        let outgoing = [
            edge("session", 1, 2, 1),
            edge("handoff", 1, 2, 9),
            edge("fork", 1, 3, 1),
            edge("session", 1, 1, 1),
        ];
        let incoming = [edge("delegate", 2, 1, 5), edge("fork", 4, 1, 6)];
        let rows = related(&id(1), &outgoing, &incoming, |_| Some(id(1)));
        assert_eq!(
            relations(&rows),
            [
                (id(2), Relation::DelegatedTo),
                (id(3), Relation::ContinuedFrom),
                (id(4), Relation::ContinuedIn),
            ]
        );
        assert_eq!(rows[0].since, DateTime::from_timestamp(300, 0).unwrap());
        assert_eq!(
            counterparts(&id(1), &outgoing, &incoming),
            [id(2), id(3), id(4)]
        );
    }

    #[test]
    fn a_report_from_before_a_transfer_is_no_current_delegation() {
        let sent = [edge("handoff", 1, 2, 1)];
        assert!(related(&id(1), &sent, &[], |_| Some(id(7))).is_empty());
        assert_eq!(
            relations(&related(&id(1), &sent, &[], |_| None)),
            [(id(2), Relation::Uses)]
        );
        // Session 2 moved from 1 to 7.
        let moved = [edge("delegate", 2, 7, 1)];
        assert_eq!(
            relations(&related(&id(2), &moved, &sent, |_| None)),
            [(id(7), Relation::DelegatedFrom)]
        );
        assert_eq!(
            relations(&related(&id(2), &[], &sent, |_| None)),
            [(id(1), Relation::ReferencedBy)]
        );
    }

    #[test]
    fn a_fork_edge_says_after_which_turn_and_at_which_commit() {
        let mut fork = edge("fork", 1, 3, 1);
        fork.metadata_json = Some(r#"{"run_id":"r9","commit":"1ee09e47d"}"#.into());
        assert_eq!(
            fork_point(&fork),
            Some(ForkPoint {
                run_id: "r9".into(),
                commit: Some("1ee09e47d".into())
            })
        );
        fork.metadata_json = Some(r#"{"run_id":"r9"}"#.into());
        assert_eq!(fork_point(&fork).unwrap().commit, None);
        fork.metadata_json = None;
        assert_eq!(fork_point(&fork), None);
        assert_eq!(fork_point(&edge("handoff", 1, 3, 1)), None);
    }

    #[test]
    fn paths_are_listed_once() {
        let mut file = edge("file", 1, 2, 1);
        file.target_task_id = None;
        file.path = Some("docs/a.md".into());
        let mut folder = file.clone();
        folder.kind = "directory".into();
        folder.path = Some("docs".into());
        let listed = paths(&[file.clone(), folder, file, edge("session", 1, 2, 1)]);
        assert_eq!(listed.len(), 2);
        assert!(matches!(
            &listed[1],
            Reference::Path {
                is_directory: true,
                ..
            }
        ));
    }
}
