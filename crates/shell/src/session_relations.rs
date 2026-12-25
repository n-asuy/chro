//! How a session relates to other sessions and files.
//!
//! A session's context-ref edges say what was recorded; these rules say what
//! the references popover and the left panel show for them: one row per
//! counterpart, named by its live title and read from this session's side.

use std::collections::HashMap;

use backend_protocol::{Task, TaskContextRef, TaskId};

use crate::session_run_state::{SessionActivity, SessionOutcome};

/// How a counterpart relates to the session, read from the session's side.
/// Declared strongest first: one counterpart shows once, under the strongest
/// relation it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SessionRelationKind {
    DelegatedTo,
    DelegatedFrom,
    ContinuedFrom,
    ContinuedIn,
    Uses,
    ReferencedBy,
}

/// Outcome of a delegated session, shown next to `DelegatedTo` only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DelegationState {
    Running,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelationTarget {
    Task(TaskId),
    Path { path: String, is_directory: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRelation {
    pub relation: SessionRelationKind,
    pub title: String,
    pub target: RelationTarget,
    pub state: Option<DelegationState>,
}

struct Edge {
    relation: SessionRelationKind,
    task_id: TaskId,
    /// Snapshot of the counterpart's title. Only an outgoing edge has one: an
    /// incoming edge's label describes this session, not the counterpart.
    snapshot: Option<String>,
    handed_off: bool,
}

fn outgoing_relation(kind: &str) -> SessionRelationKind {
    match kind {
        "delegate" => SessionRelationKind::DelegatedFrom,
        "handoff" => SessionRelationKind::DelegatedTo,
        "fork" => SessionRelationKind::ContinuedFrom,
        _ => SessionRelationKind::Uses,
    }
}

fn incoming_relation(kind: &str) -> SessionRelationKind {
    match kind {
        "delegate" => SessionRelationKind::DelegatedTo,
        "handoff" => SessionRelationKind::DelegatedFrom,
        "fork" => SessionRelationKind::ContinuedIn,
        _ => SessionRelationKind::ReferencedBy,
    }
}

fn trimmed(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

pub fn short_task_id(task_id: TaskId) -> String {
    task_id
        .to_string()
        .chars()
        .filter(|ch| *ch != '-')
        .take(8)
        .collect()
}

fn path_title(path: &str) -> String {
    path.split('/')
        .rfind(|part| !part.is_empty())
        .unwrap_or(path)
        .to_string()
}

fn delegation_state(
    activity: Option<SessionActivity>,
    handed_off: bool,
) -> Option<DelegationState> {
    match activity {
        Some(activity) if activity.is_busy() => Some(DelegationState::Running),
        Some(SessionActivity::Idle(SessionOutcome::Failed)) => Some(DelegationState::Failed),
        Some(SessionActivity::Idle(SessionOutcome::Completed)) => Some(DelegationState::Done),
        _ => handed_off.then_some(DelegationState::Done),
    }
}

/// Keeps one edge per counterpart, under its strongest relation, at the
/// position the counterpart first appeared.
fn add_edge(edges: &mut Vec<Edge>, session: TaskId, edge: Edge) {
    if edge.task_id == session {
        return;
    }
    let Some(existing) = edges.iter_mut().find(|known| known.task_id == edge.task_id) else {
        edges.push(edge);
        return;
    };
    existing.relation = existing.relation.min(edge.relation);
    existing.snapshot = existing.snapshot.take().or(edge.snapshot);
    existing.handed_off |= edge.handed_off;
}

// Task updates are streamed. Reference lists can still be cached from
// before a transfer, and a historical handoff may outlive its delegate.
fn live_delegation(session: TaskId, child: &Task) -> Option<Edge> {
    let parent = child.delegated_from_id?;
    let (relation, task_id) = if child.id == session {
        (SessionRelationKind::DelegatedFrom, parent)
    } else if parent == session {
        (SessionRelationKind::DelegatedTo, child.id)
    } else {
        return None;
    };
    Some(Edge {
        relation,
        task_id,
        snapshot: None,
        handed_off: false,
    })
}

/// Collapses a session's context-ref edges into one row per counterpart.
///
/// Delegation writes two edges for one relationship (the delegated session's
/// `delegate` edge and the delegating session's `handoff` edge), and a
/// counterpart can also be referenced on top of being delegated to, so rows are
/// keyed by counterpart and keep the strongest relation. Rows are ordered by
/// relation, with running delegations first among `DelegatedTo`.
pub fn session_relations(
    task_id: TaskId,
    outgoing: &[TaskContextRef],
    incoming: &[TaskContextRef],
    tasks_by_id: &HashMap<TaskId, &Task>,
    activity: impl Fn(&Task) -> SessionActivity,
) -> Vec<SessionRelation> {
    let mut edges = Vec::new();
    let mut paths = Vec::<SessionRelation>::new();

    // Reports stay with the parent that received them. A report alone
    // must not present that parent as a second current delegator.
    let current_parent = |child: TaskId| {
        tasks_by_id
            .get(&child)
            .and_then(|task| task.delegated_from_id)
    };
    let moved = |child, parent| current_parent(child).is_some_and(|current| current != parent);
    for reference in outgoing {
        if let Some(target) = reference.target_task_id {
            if (reference.kind == "handoff" && moved(target, task_id))
                || (reference.kind == "delegate" && moved(task_id, target))
            {
                continue;
            }
            add_edge(
                &mut edges,
                task_id,
                Edge {
                    // Without a live parent or a matching delegate edge,
                    // retain the historical reference under its snapshot title.
                    relation: if reference.kind == "handoff" && current_parent(target).is_none() {
                        SessionRelationKind::Uses
                    } else {
                        outgoing_relation(&reference.kind)
                    },
                    task_id: target,
                    snapshot: trimmed(reference.label.as_deref()).map(str::to_string),
                    handed_off: reference.kind == "handoff",
                },
            );
            continue;
        }
        let Some(path) = trimmed(reference.path.as_deref()) else {
            continue;
        };
        let target = RelationTarget::Path {
            path: path.to_string(),
            is_directory: reference.kind == "directory",
        };
        let listed = paths.iter().any(
            |row| matches!(&row.target, RelationTarget::Path { path: known, .. } if known == path),
        );
        if !listed {
            paths.push(SessionRelation {
                relation: SessionRelationKind::Uses,
                title: path_title(path),
                target,
                state: None,
            });
        }
    }

    for reference in incoming {
        if (reference.kind == "handoff" && moved(task_id, reference.task_id))
            || (reference.kind == "delegate" && moved(reference.task_id, task_id))
        {
            continue;
        }
        add_edge(
            &mut edges,
            task_id,
            Edge {
                relation: if reference.kind == "handoff" && current_parent(task_id).is_none() {
                    SessionRelationKind::ReferencedBy
                } else {
                    incoming_relation(&reference.kind)
                },
                task_id: reference.task_id,
                snapshot: None,
                handed_off: false,
            },
        );
    }

    for task in tasks_by_id.values() {
        if let Some(edge) = live_delegation(task_id, task) {
            add_edge(&mut edges, task_id, edge);
        }
    }

    let mut rows = edges
        .into_iter()
        .map(|edge| {
            let task = tasks_by_id.get(&edge.task_id).copied();
            let title = task
                .and_then(|task| trimmed(Some(&task.title)))
                .map(str::to_string)
                .or(edge.snapshot)
                .unwrap_or_else(|| short_task_id(edge.task_id));
            SessionRelation {
                relation: edge.relation,
                title,
                target: RelationTarget::Task(edge.task_id),
                state: (edge.relation == SessionRelationKind::DelegatedTo)
                    .then(|| delegation_state(task.map(&activity), edge.handed_off))
                    .flatten(),
            }
        })
        .chain(paths)
        .collect::<Vec<_>>();
    // Tasks before paths within a relation: the sort is stable, so edge order
    // (sort order for outgoing, newest first for incoming) survives.
    rows.sort_by_key(|row| (row.relation, row.state != Some(DelegationState::Running)));
    rows
}

/// How a session list tells a counterpart of the selected session apart.
/// Declared strongest first, as [`SessionRelationKind`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ListRelation {
    /// Either end of a delegation. The tree's own lines show it.
    Delegation,
    Continuation,
    Reference,
}

/// A session and every other session it relates to, in either direction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListRelations {
    pub session: TaskId,
    pub counterparts: HashMap<TaskId, ListRelation>,
}

/// What a session list shows for the session it follows. `None` when the
/// session relates to no other session.
pub fn list_relations(
    session: TaskId,
    outgoing: &[TaskContextRef],
    incoming: &[TaskContextRef],
    tasks: &[Task],
) -> Option<ListRelations> {
    let relation = |kind: &str| match kind {
        // Delegations come from the live tasks below: a cached edge may
        // outlive a transfer to another delegator.
        "delegate" | "handoff" => None,
        "fork" => Some(ListRelation::Continuation),
        _ => Some(ListRelation::Reference),
    };
    let recorded = outgoing
        .iter()
        .filter_map(|edge| Some((edge.target_task_id?, relation(&edge.kind)?)))
        .chain(
            incoming
                .iter()
                .filter_map(|edge| Some((edge.task_id, relation(&edge.kind)?))),
        );
    let delegated = tasks
        .iter()
        .filter_map(|task| live_delegation(session, task))
        .map(|edge| (edge.task_id, ListRelation::Delegation));
    let mut counterparts = HashMap::new();
    for (task, relation) in recorded.chain(delegated) {
        if task != session {
            counterparts
                .entry(task)
                .and_modify(|known: &mut ListRelation| *known = relation.min(*known))
                .or_insert(relation);
        }
    }
    (!counterparts.is_empty()).then_some(ListRelations {
        session,
        counterparts,
    })
}

/// For each task, how many of the sessions it delegated are running right now.
/// Tasks with none are absent.
pub fn running_delegation_counts(
    tasks: &[Task],
    activity: impl Fn(&Task) -> SessionActivity,
) -> HashMap<TaskId, usize> {
    let mut counts = HashMap::new();
    for task in tasks.iter().filter(|task| activity(task).is_busy()) {
        if let Some(delegator) = task.delegated_from_id {
            *counts.entry(delegator).or_insert(0) += 1;
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_run_state::task_activity;
    use backend_protocol::{ProjectId, TaskStatus};
    use chrono::{TimeZone, Utc};
    use uuid::Uuid;

    fn id(name: &str) -> TaskId {
        let mut seed = 0u128;
        for byte in name.bytes() {
            seed = seed.wrapping_mul(131).wrapping_add(u128::from(byte));
        }
        TaskId::from_uuid(Uuid::from_u128(seed))
    }

    fn me() -> TaskId {
        id("me")
    }

    fn task(name: &str) -> Task {
        let at = Utc.with_ymd_and_hms(2026, 10, 31, 0, 0, 0).unwrap();
        Task {
            title_pinned: false,
            id: id(name),
            slug: None,
            project_id: ProjectId::from_uuid(Uuid::from_u128(1)),
            parent_task_id: None,
            title: format!("title of {name}"),
            home_dir: None,
            icon: None,
            archived_at: None,
            description: None,
            status: TaskStatus::InProgress,
            due_at: None,
            branch: None,
            worktree_path: None,
            worktree_deleted: false,
            active_session_id: None,
            awaiting_input: false,
            created_at: at,
            updated_at: at,
            sort_order: 0,
            last_executor: None,
            last_summary: None,
            forked_from_title: None,
            delegated_from_title: None,
            delegated_from_id: None,
            note: None,
            merge_state: None,
            archive_reason: None,
        }
    }

    fn reference(kind: &str) -> TaskContextRef {
        let at = Utc.with_ymd_and_hms(2026, 10, 31, 0, 0, 0).unwrap();
        TaskContextRef {
            id: Uuid::new_v4(),
            task_id: me(),
            task_session_id: None,
            task_run_id: None,
            kind: kind.into(),
            target_task_id: None,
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

    fn outgoing_to(kind: &str, target: &str) -> TaskContextRef {
        TaskContextRef {
            target_task_id: Some(id(target)),
            ..reference(kind)
        }
    }

    fn outgoing_path(kind: &str, path: &str) -> TaskContextRef {
        TaskContextRef {
            path: Some(path.into()),
            ..reference(kind)
        }
    }

    fn incoming_from(kind: &str, source: &str) -> TaskContextRef {
        TaskContextRef {
            task_id: id(source),
            target_task_id: Some(me()),
            ..reference(kind)
        }
    }

    fn labeled(reference: TaskContextRef, label: &str) -> TaskContextRef {
        TaskContextRef {
            label: Some(label.into()),
            ..reference
        }
    }

    fn by_id(tasks: &[Task]) -> HashMap<TaskId, &Task> {
        tasks.iter().map(|task| (task.id, task)).collect()
    }

    #[test]
    fn names_the_counterpart_with_its_live_title_never_the_incoming_rows_label() {
        // A child's delegate edge snapshots the delegating task's title. Read
        // from the delegating side, that label is our own name, not the child's.
        let incoming = [labeled(incoming_from("delegate", "child"), "my own title")];
        let tasks = [Task {
            title: "Schema migration".into(),
            ..task("child")
        }];
        let rows = session_relations(me(), &[], &incoming, &by_id(&tasks), task_activity);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].relation, SessionRelationKind::DelegatedTo);
        assert_eq!(rows[0].target, RelationTarget::Task(id("child")));
        assert_eq!(rows[0].title, "Schema migration");
    }

    #[test]
    fn folds_a_childs_delegate_edge_and_our_handoff_for_it_into_one_row() {
        let outgoing = [labeled(outgoing_to("handoff", "child"), "Schema migration")];
        let incoming = [incoming_from("delegate", "child")];
        let tasks = [Task {
            status: TaskStatus::Completed,
            ..task("child")
        }];
        let rows = session_relations(me(), &outgoing, &incoming, &by_id(&tasks), task_activity);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].relation, SessionRelationKind::DelegatedTo);
        assert_eq!(rows[0].state, Some(DelegationState::Done));
    }

    #[test]
    fn reparent_does_not_display_historical_reports_as_current_delegations() {
        let tasks = [Task {
            delegated_from_id: Some(id("new")),
            ..task("me")
        }];
        let rows = session_relations(
            me(),
            &[outgoing_to("delegate", "new")],
            &[incoming_from("handoff", "old")],
            &by_id(&tasks),
            task_activity,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].target, RelationTarget::Task(id("new")));
        let tasks = [Task {
            delegated_from_id: Some(id("new")),
            ..task("child")
        }];
        assert!(session_relations(
            me(),
            &[outgoing_to("handoff", "child")],
            &[incoming_from("delegate", "child")],
            &by_id(&tasks),
            task_activity
        )
        .is_empty());
    }

    #[test]
    fn shows_the_delegating_task_once_on_the_delegated_side() {
        let outgoing = [labeled(outgoing_to("delegate", "lead"), "Billing revamp")];
        let incoming = [incoming_from("handoff", "lead")];
        let rows = session_relations(me(), &outgoing, &incoming, &HashMap::new(), task_activity);
        assert_eq!(
            rows,
            [SessionRelation {
                relation: SessionRelationKind::DelegatedFrom,
                title: "Billing revamp".into(),
                target: RelationTarget::Task(id("lead")),
                state: None,
            }]
        );
    }

    #[test]
    fn falls_back_to_the_outgoing_snapshot_then_a_short_id_when_the_counterpart_is_gone() {
        let gone =
            TaskId::from_uuid(Uuid::parse_str("1234abcd-ffff-0000-0000-000000000000").unwrap());
        let outgoing = [
            labeled(outgoing_to("handoff", "gone-child"), "Old title"),
            TaskContextRef {
                target_task_id: Some(gone),
                ..reference("session")
            },
        ];
        let rows = session_relations(me(), &outgoing, &[], &HashMap::new(), task_activity);
        assert_eq!(
            rows.iter()
                .map(|row| row.title.as_str())
                .collect::<Vec<_>>(),
            ["Old title", "1234abcd"]
        );
    }

    #[test]
    fn derives_delegation_state_from_the_live_task_running_first() {
        let incoming = [
            incoming_from("delegate", "done"),
            incoming_from("delegate", "failed"),
            incoming_from("delegate", "running"),
            incoming_from("delegate", "queued"),
        ];
        let tasks = [
            Task {
                status: TaskStatus::Completed,
                ..task("done")
            },
            Task {
                status: TaskStatus::Failed,
                ..task("failed")
            },
            Task {
                active_session_id: Some(Uuid::from_u128(9)),
                status: TaskStatus::Completed,
                ..task("running")
            },
            // Not started: the server keeps a task in progress only while a
            // run is active.
            Task {
                status: TaskStatus::Pending,
                ..task("queued")
            },
        ];
        let rows = session_relations(me(), &[], &incoming, &by_id(&tasks), task_activity);
        assert_eq!(
            rows.iter()
                .map(|row| (row.target.clone(), row.state))
                .collect::<Vec<_>>(),
            [
                (
                    RelationTarget::Task(id("running")),
                    Some(DelegationState::Running)
                ),
                (
                    RelationTarget::Task(id("done")),
                    Some(DelegationState::Done)
                ),
                (
                    RelationTarget::Task(id("failed")),
                    Some(DelegationState::Failed)
                ),
                (RelationTarget::Task(id("queued")), None),
            ]
        );
    }

    #[test]
    fn historical_reports_alone_do_not_establish_a_current_parent() {
        let outgoing = [labeled(outgoing_to("handoff", "gone"), "x")];
        let rows = session_relations(me(), &outgoing, &[], &HashMap::new(), task_activity);
        assert_eq!(rows[0].title, "x");
        assert_eq!(rows[0].relation, SessionRelationKind::Uses);
        let incoming = [incoming_from("handoff", "old")];
        let tasks = [task("me")];
        let rows = session_relations(me(), &[], &incoming, &by_id(&tasks), task_activity);
        assert_eq!(rows[0].relation, SessionRelationKind::ReferencedBy);
    }

    #[test]
    fn keeps_the_strongest_relation_per_counterpart_and_orders_by_relation() {
        use SessionRelationKind::*;
        let outgoing = [
            outgoing_path("file", "docs/billing.md"),
            outgoing_to("session", "peer"),
            outgoing_to("session", "child"),
            outgoing_to("fork", "origin"),
            outgoing_to("delegate", "lead"),
        ];
        let incoming = [
            incoming_from("session", "reader"),
            incoming_from("delegate", "child"),
            incoming_from("fork", "copy"),
        ];
        let rows = session_relations(me(), &outgoing, &incoming, &HashMap::new(), task_activity);
        let task_row = |name: &str| RelationTarget::Task(id(name));
        assert_eq!(
            rows.iter()
                .map(|row| (row.relation, row.target.clone()))
                .collect::<Vec<_>>(),
            [
                (DelegatedTo, task_row("child")),
                (DelegatedFrom, task_row("lead")),
                (ContinuedFrom, task_row("origin")),
                (ContinuedIn, task_row("copy")),
                (Uses, task_row("peer")),
                (
                    Uses,
                    RelationTarget::Path {
                        path: "docs/billing.md".into(),
                        is_directory: false,
                    }
                ),
                (ReferencedBy, task_row("reader")),
            ]
        );
    }

    #[test]
    fn lists_a_path_once_and_marks_directories() {
        let outgoing = [
            outgoing_path("directory", "src/"),
            outgoing_path("file", "README.md"),
            TaskContextRef {
                task_session_id: Some(Uuid::from_u128(7)),
                ..outgoing_path("file", "README.md")
            },
        ];
        let rows = session_relations(me(), &outgoing, &[], &HashMap::new(), task_activity);
        assert_eq!(
            rows,
            [
                SessionRelation {
                    relation: SessionRelationKind::Uses,
                    title: "src".into(),
                    target: RelationTarget::Path {
                        path: "src/".into(),
                        is_directory: true,
                    },
                    state: None,
                },
                SessionRelation {
                    relation: SessionRelationKind::Uses,
                    title: "README.md".into(),
                    target: RelationTarget::Path {
                        path: "README.md".into(),
                        is_directory: false,
                    },
                    state: None,
                },
            ]
        );
    }

    #[test]
    fn skips_edges_that_point_back_at_the_session_itself_or_at_nothing() {
        let outgoing = [outgoing_to("session", "me"), reference("session")];
        assert!(session_relations(me(), &outgoing, &[], &HashMap::new(), task_activity).is_empty());
    }

    #[test]
    fn counts_each_tasks_delegated_sessions_that_are_running_now() {
        let delegated = |name: &str, lead: &str, running: bool| Task {
            delegated_from_id: Some(id(lead)),
            active_session_id: running.then(|| Uuid::from_u128(5)),
            status: if running {
                TaskStatus::InProgress
            } else {
                TaskStatus::Completed
            },
            ..task(name)
        };
        let counts = running_delegation_counts(
            &[
                task("lead"),
                delegated("a", "lead", true),
                delegated("b", "lead", true),
                delegated("c", "lead", false),
                delegated("d", "other", true),
            ],
            task_activity,
        );
        assert_eq!(counts.get(&id("lead")), Some(&2));
        assert_eq!(counts.get(&id("other")), Some(&1));
        assert!(!counts.contains_key(&id("a")));
    }

    fn counterparts(
        session: TaskId,
        outgoing: &[TaskContextRef],
        incoming: &[TaskContextRef],
        tasks: &[Task],
    ) -> HashMap<TaskId, ListRelation> {
        list_relations(session, outgoing, incoming, tasks)
            .map(|relations| {
                assert_eq!(relations.session, session);
                relations.counterparts
            })
            .unwrap_or_default()
    }

    #[test]
    fn list_relations_hold_every_related_session_in_either_direction() {
        let outgoing = [
            outgoing_to("handoff", "child"),
            outgoing_to("fork", "origin"),
            outgoing_to("session", "used"),
            outgoing_path("file", "README.md"),
        ];
        let incoming = [
            incoming_from("fork", "continued"),
            incoming_from("session", "reader"),
        ];
        assert_eq!(
            counterparts(
                me(),
                &outgoing,
                &incoming,
                &[Task {
                    delegated_from_id: Some(me()),
                    ..task("child")
                }]
            ),
            HashMap::from([
                (id("child"), ListRelation::Delegation),
                (id("origin"), ListRelation::Continuation),
                (id("continued"), ListRelation::Continuation),
                (id("used"), ListRelation::Reference),
                (id("reader"), ListRelation::Reference),
            ])
        );
    }

    #[test]
    fn a_counterpart_related_twice_keeps_its_strongest_relation() {
        let tasks = [Task {
            delegated_from_id: Some(me()),
            ..task("child")
        }];
        let outgoing = [
            outgoing_to("session", "child"),
            outgoing_to("session", "origin"),
            outgoing_to("fork", "origin"),
        ];
        assert_eq!(
            counterparts(
                me(),
                &outgoing,
                &[incoming_from("session", "origin")],
                &tasks
            ),
            HashMap::from([
                (id("child"), ListRelation::Delegation),
                (id("origin"), ListRelation::Continuation),
            ])
        );
    }

    #[test]
    fn reparent_switches_the_delegator_even_with_cached_delegate_and_handoff() {
        let tasks = [Task {
            delegated_from_id: Some(id("new")),
            ..task("me")
        }];
        let outgoing = [outgoing_to("delegate", "old")];
        let incoming = [incoming_from("handoff", "old")];
        assert_eq!(
            counterparts(me(), &outgoing, &incoming, &tasks),
            HashMap::from([(id("new"), ListRelation::Delegation)])
        );
        assert_eq!(
            counterparts(id("new"), &[], &[], &tasks),
            HashMap::from([(me(), ListRelation::Delegation)])
        );
        assert!(counterparts(id("old"), &[outgoing_to("handoff", "me")], &[], &tasks).is_empty());
        let rows = session_relations(me(), &outgoing, &incoming, &by_id(&tasks), task_activity);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].target, RelationTarget::Task(id("new")));
    }

    #[test]
    fn a_session_related_to_no_other_session_has_no_list_relations() {
        let outgoing = [
            outgoing_path("file", "README.md"),
            outgoing_to("session", "me"),
        ];
        assert_eq!(list_relations(me(), &outgoing, &[], &[]), None);
    }
}
