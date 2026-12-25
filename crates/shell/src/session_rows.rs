//! How a left-panel section's sessions become rows.

use std::collections::{HashMap, HashSet};

use backend_protocol::{Task, TaskId};

use crate::session_run_state::SessionActivity;

/// Where a row sits in a section's delegation tree. A flat list is all
/// top-level rows; with nesting on, a delegated session sits under the session
/// that delegated it, one level deeper.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionNesting {
    /// Nesting level, 0 at the top of the section.
    pub depth: usize,
    /// Immediate children in this section, matching the delegation list.
    /// Each grandchild counts only on its own parent's row.
    pub direct_child_count: usize,
    /// Sessions nested under this row at any depth, shown or not.
    pub descendant_count: usize,
    /// Whether the nested sessions are shown. False for a leaf.
    pub expanded: bool,
    /// Direct children shown below this row that are running. Their own rows
    /// carry the spinner, so the row's running-delegation count leaves them out.
    pub shown_running_children: usize,
    /// A session hidden under this collapsed row is waiting on the user.
    pub hidden_needs_input: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionListRow {
    pub task: Task,
    pub nesting: SessionNesting,
}

/// Where a delegation tree sits among its siblings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionTreeRank {
    /// The delegating session's own position.
    Root,
    /// The position of the tree's earliest member, so under a recency sort a
    /// tree whose delegated work is active does not sink below idle sessions.
    Subtree,
}

pub struct SessionRowsOptions<'a> {
    /// Nest delegated sessions under their delegator. Off keeps the list flat.
    pub nest: bool,
    /// Delegating sessions whose nested sessions are hidden.
    pub collapsed: &'a HashSet<TaskId>,
    pub rank: SessionTreeRank,
    /// What each session is doing (the shell's session projection).
    pub activity: &'a dyn Fn(&Task) -> SessionActivity,
}

struct DelegationForest {
    roots: Vec<usize>,
    children: Vec<Vec<usize>>,
}

impl DelegationForest {
    /// Only a delegation edge nests, and only when the delegator is in the same
    /// list: a session whose delegator is archived, pinned elsewhere, or in
    /// another project stays at the top level, where its row still names the
    /// delegator. Sessions on a delegation cycle have no well-defined parent
    /// and stay at the top level too, which also keeps this a forest.
    fn new(tasks: &[Task]) -> Self {
        let index_of = tasks
            .iter()
            .enumerate()
            .map(|(index, task)| (task.id, index))
            .collect::<HashMap<_, _>>();
        let listed_parent = |index: usize| {
            tasks[index]
                .delegated_from_id
                .and_then(|parent| index_of.get(&parent).copied())
        };
        let on_cycle = |index: usize| {
            let mut seen = HashSet::new();
            let mut at = listed_parent(index);
            while let Some(ancestor) = at {
                if ancestor == index {
                    return true;
                }
                if !seen.insert(ancestor) {
                    return false;
                }
                at = listed_parent(ancestor);
            }
            false
        };

        let mut forest = Self {
            roots: Vec::new(),
            children: vec![Vec::new(); tasks.len()],
        };
        for index in 0..tasks.len() {
            match listed_parent(index).filter(|_| !on_cycle(index)) {
                Some(parent) => forest.children[parent].push(index),
                None => forest.roots.push(index),
            }
        }
        forest
    }

    fn descendants(&self, index: usize) -> Vec<usize> {
        let mut found = Vec::new();
        let mut pending = self.children[index].clone();
        while let Some(next) = pending.pop() {
            found.push(next);
            pending.extend_from_slice(&self.children[next]);
        }
        found
    }

    fn tree_rank(&self, index: usize, rank: SessionTreeRank) -> usize {
        match rank {
            SessionTreeRank::Root => index,
            SessionTreeRank::Subtree => self
                .descendants(index)
                .into_iter()
                .min()
                .map_or(index, |earliest| earliest.min(index)),
        }
    }

    fn ranked(&self, level: &[usize], rank: SessionTreeRank) -> Vec<usize> {
        let mut level = level.to_vec();
        level.sort_by_key(|&index| self.tree_rank(index, rank));
        level
    }
}

/// Turns a section's sessions, already sorted by the caller, into rows.
pub fn build_session_rows(tasks: &[Task], options: &SessionRowsOptions<'_>) -> Vec<SessionListRow> {
    if !options.nest {
        return tasks
            .iter()
            .map(|task| SessionListRow {
                task: task.clone(),
                nesting: SessionNesting::default(),
            })
            .collect();
    }

    fn visit(
        index: usize,
        depth: usize,
        tasks: &[Task],
        forest: &DelegationForest,
        options: &SessionRowsOptions<'_>,
        rows: &mut Vec<SessionListRow>,
    ) {
        let task = &tasks[index];
        let kids = forest.ranked(&forest.children[index], options.rank);
        let hidden = forest.descendants(index);
        let expanded = !kids.is_empty() && !options.collapsed.contains(&task.id);
        rows.push(SessionListRow {
            task: task.clone(),
            nesting: SessionNesting {
                depth,
                direct_child_count: kids.len(),
                descendant_count: hidden.len(),
                expanded,
                shown_running_children: if expanded {
                    kids.iter()
                        .filter(|&&kid| (options.activity)(&tasks[kid]).is_busy())
                        .count()
                } else {
                    0
                },
                hidden_needs_input: !expanded
                    && hidden
                        .iter()
                        .any(|&index| (options.activity)(&tasks[index]).needs_input()),
            },
        });
        if expanded {
            for kid in kids {
                visit(kid, depth + 1, tasks, forest, options, rows);
            }
        }
    }

    let forest = DelegationForest::new(tasks);
    let mut rows = Vec::with_capacity(tasks.len());
    for root in forest.ranked(&forest.roots, options.rank) {
        visit(root, 0, tasks, &forest, options, &mut rows);
    }
    rows
}

/// A preview of already nested rows; counts refer to displayed rows, not
/// descendants hidden by a delegation collapse.
pub struct SessionRowsPreview {
    pub visible: Vec<SessionListRow>,
    pub hidden_count: usize,
}

/// Preserve the ancestor chain of a focused or blocked row past the fold.
/// A collapsed delegator hiding a blocked descendant must also stay visible.
pub fn preview_session_rows(
    rows: &[SessionListRow],
    is_active: impl Fn(&Task) -> bool,
    activity: impl Fn(&Task) -> SessionActivity,
) -> SessionRowsPreview {
    let tasks = rows.iter().map(|row| row.task.clone()).collect::<Vec<_>>();
    let preview = crate::session_grouping::preview_sessions(&tasks, is_active, &activity);
    if preview.hidden_count == 0 {
        return SessionRowsPreview {
            visible: rows.to_vec(),
            hidden_count: 0,
        };
    }
    let mut kept = preview
        .visible
        .iter()
        .map(|task| task.id)
        .collect::<HashSet<_>>();
    let mut ancestors: Vec<TaskId> = Vec::new();
    for row in rows {
        ancestors.truncate(row.nesting.depth);
        if kept.contains(&row.task.id) || row.nesting.hidden_needs_input {
            kept.extend(ancestors.iter().copied());
            kept.insert(row.task.id);
        }
        ancestors.push(row.task.id);
    }
    let mut visible = rows
        .iter()
        .filter(|row| kept.contains(&row.task.id))
        .cloned()
        .collect::<Vec<_>>();
    let hidden_count = rows.len() - visible.len();
    if hidden_count < 2 {
        SessionRowsPreview {
            visible: rows.to_vec(),
            hidden_count: 0,
        }
    } else {
        // The running badge excludes only children whose spinner is actually
        // shown. A child hidden by this fold still belongs in that badge.
        let mut shown_running = HashMap::<TaskId, usize>::new();
        for row in &visible {
            if row.nesting.depth > 0 && activity(&row.task).is_busy() {
                if let Some(parent) = row.task.delegated_from_id {
                    *shown_running.entry(parent).or_default() += 1;
                }
            }
        }
        for row in &mut visible {
            row.nesting.shown_running_children =
                shown_running.get(&row.task.id).copied().unwrap_or(0);
        }
        SessionRowsPreview {
            visible,
            hidden_count,
        }
    }
}

/// What a session row says under its title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionSubline<'a> {
    Note(&'a str),
    Summary(&'a str),
    Forked(&'a str),
    Delegated(&'a str),
    Project(&'a str),
}

/// One sub-line, one fact. The relation comes first and shows whatever the
/// list displays: a list is where related sessions are told apart, and a
/// continued row is only legible if you can see what it continues. A row
/// nested under the session that delegated it skips the delegation: its
/// position says it. The rest shows only with the summary line turned on.
/// While a turn runs, the agent's own note wins: it says what is happening
/// now. Otherwise the run outcome wins: it says what the session actually
/// did, which no other row element carries; a note set before any run
/// finished comes next, then the project name for pinned rows.
pub fn session_subline<'a>(
    task: &'a Task,
    activity: SessionActivity,
    project_label: Option<&'a str>,
    nested_under_delegator: bool,
    show_summary: bool,
) -> Option<SessionSubline<'a>> {
    if let Some(relation) = relation_subline(task, nested_under_delegator) {
        return Some(relation);
    }
    if !show_summary {
        return None;
    }
    let note = task.note.as_deref().map(SessionSubline::Note);
    if activity.is_busy() && note.is_some() {
        return note;
    }
    if let Some(summary) = &task.last_summary {
        return Some(SessionSubline::Summary(summary));
    }
    note.or_else(|| project_label.map(SessionSubline::Project))
}

/// The session a row continues or, away from its delegator, was delegated
/// by: the sub-line every list shows, summary line or not.
pub fn relation_subline(task: &Task, nested_under_delegator: bool) -> Option<SessionSubline<'_>> {
    if let Some(title) = &task.forked_from_title {
        return Some(SessionSubline::Forked(title));
    }
    task.delegated_from_title
        .as_deref()
        .filter(|_| !nested_under_delegator)
        .map(SessionSubline::Delegated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_run_state::task_activity;
    use backend_protocol::{ProjectId, TaskStatus};
    use chrono::{TimeZone, Utc};
    use uuid::Uuid;

    #[test]
    fn fold_keeps_nested_blocked_rows_with_their_ancestors_and_exact_counts() {
        let mut tasks = (0..6).map(|i| task(&format!("t{i}"))).collect::<Vec<_>>();
        tasks.extend([
            task("lead"),
            child("mid", "lead"),
            child("leaf", "mid"),
            task("tail"),
        ]);
        tasks[8].awaiting_input = true;
        let rows = nested(&tasks, &HashSet::new(), SessionTreeRank::Root);
        let preview = preview_session_rows(&rows, |_| false, task_activity);
        assert_eq!(preview.hidden_count, 2);
        assert_eq!(
            preview
                .visible
                .iter()
                .map(|row| row.task.title.as_str())
                .collect::<Vec<_>>(),
            ["t0", "t1", "t2", "t3", "t4", "lead", "mid", "leaf"]
        );
        assert_eq!(preview.visible[7].nesting.depth, 2);
        let focused = preview_session_rows(&rows, |task| task.id == id("leaf"), task_activity);
        assert_eq!(focused.visible, preview.visible);
    }

    #[test]
    fn fold_keeps_a_collapsed_delegator_hiding_a_blocked_session() {
        let mut tasks = (0..6).map(|i| task(&format!("t{i}"))).collect::<Vec<_>>();
        let mut blocked = child("blocked", "lead");
        blocked.awaiting_input = true;
        tasks.extend([task("lead"), blocked, task("tail")]);
        let rows = nested(&tasks, &collapsed(&["lead"]), SessionTreeRank::Root);
        let preview = preview_session_rows(&rows, |_| false, task_activity);
        assert_eq!(preview.hidden_count, 2);
        assert_eq!(preview.visible.last().unwrap().task.id, id("lead"));
        assert_eq!(preview.visible.last().unwrap().nesting.descendant_count, 1);
        assert_eq!(preview.visible.len() + preview.hidden_count, rows.len());
    }

    #[test]
    fn folded_parent_badge_still_counts_a_running_child_hidden_by_the_fold() {
        let mut tasks = (0..4).map(|i| task(&format!("t{i}"))).collect::<Vec<_>>();
        let mut running = child("running", "lead");
        running.active_session_id = Some(Uuid::from_u128(23));
        tasks.extend([task("lead"), running, task("tail1"), task("tail2")]);
        let rows = nested(&tasks, &HashSet::new(), SessionTreeRank::Root);
        assert_eq!(rows[4].nesting.shown_running_children, 1);
        let preview = preview_session_rows(&rows, |_| false, task_activity);
        assert_eq!(preview.hidden_count, 3);
        assert_eq!(preview.visible[4].nesting.shown_running_children, 0);
        let focused = preview_session_rows(&rows, |task| task.id == id("running"), task_activity);
        assert_eq!(focused.visible[4].nesting.shown_running_children, 1);
    }

    #[test]
    fn flat_row_preview_matches_existing_preview_for_every_focused_row() {
        for count in 0..12 {
            let tasks = (0..count)
                .map(|i| task(&format!("t{i}")))
                .collect::<Vec<_>>();
            let rows = build_session_rows(
                &tasks,
                &SessionRowsOptions {
                    nest: false,
                    collapsed: &HashSet::new(),
                    rank: SessionTreeRank::Root,
                    activity: &task_activity,
                },
            );
            for active in 0..=count {
                let focused = |task: &Task| task.id == id(&format!("t{active}"));
                let old = crate::session_grouping::preview_sessions(&tasks, focused, task_activity);
                let new = preview_session_rows(&rows, focused, task_activity);
                assert_eq!(new.hidden_count, old.hidden_count);
                assert_eq!(
                    new.visible
                        .into_iter()
                        .map(|row| row.task)
                        .collect::<Vec<_>>(),
                    old.visible
                );
            }
        }
    }

    fn id(name: &str) -> TaskId {
        let mut seed = 0u128;
        for byte in name.bytes() {
            seed = seed.wrapping_mul(131).wrapping_add(u128::from(byte));
        }
        TaskId::from_uuid(Uuid::from_u128(seed))
    }

    fn task(name: &str) -> Task {
        let at = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();
        Task {
            title_pinned: false,
            id: id(name),
            slug: None,
            project_id: ProjectId::from_uuid(Uuid::from_u128(1)),
            parent_task_id: None,
            title: name.into(),
            home_dir: None,
            icon: None,
            archived_at: None,
            description: None,
            status: TaskStatus::Completed,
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

    fn child(name: &str, parent: &str) -> Task {
        Task {
            delegated_from_id: Some(id(parent)),
            ..task(name)
        }
    }

    fn collapsed(names: &[&str]) -> HashSet<TaskId> {
        names.iter().map(|name| id(name)).collect()
    }

    fn nested(
        tasks: &[Task],
        collapsed: &HashSet<TaskId>,
        rank: SessionTreeRank,
    ) -> Vec<SessionListRow> {
        build_session_rows(
            tasks,
            &SessionRowsOptions {
                nest: true,
                collapsed,
                rank,
                activity: &task_activity,
            },
        )
    }

    fn outline(rows: &[SessionListRow]) -> Vec<String> {
        rows.iter()
            .map(|row| format!("{}{}", "  ".repeat(row.nesting.depth), row.task.title))
            .collect()
    }

    #[test]
    fn without_nesting_keeps_every_session_at_the_top_level_in_input_order() {
        let none = HashSet::new();
        let rows = build_session_rows(
            &[task("a"), child("b", "a")],
            &SessionRowsOptions {
                nest: false,
                collapsed: &none,
                rank: SessionTreeRank::Root,
                activity: &task_activity,
            },
        );
        assert_eq!(outline(&rows), ["a", "b"]);
        assert!(rows
            .iter()
            .all(|row| row.nesting == SessionNesting::default()));
    }

    #[test]
    fn places_delegated_sessions_directly_under_the_delegating_one() {
        let rows = nested(
            &[child("b", "a"), task("x"), task("a"), child("c", "a")],
            &HashSet::new(),
            SessionTreeRank::Root,
        );
        assert_eq!(outline(&rows), ["x", "a", "  b", "  c"]);
    }

    #[test]
    fn nests_chains_beyond_one_level() {
        let rows = nested(
            &[child("c", "b"), child("b", "a"), task("a")],
            &HashSet::new(),
            SessionTreeRank::Root,
        );
        assert_eq!(outline(&rows), ["a", "  b", "    c"]);
        assert_eq!(
            rows.iter()
                .map(|row| row.nesting.descendant_count)
                .collect::<Vec<_>>(),
            [2, 1, 0]
        );
    }

    #[test]
    fn reparent_three_children_counts_grandchildren_only_under_their_own_parent() {
        let mut tasks = vec![
            task("old"),
            task("new"),
            child("text", "old"),
            child("graph", "old"),
            child("tables", "old"),
            child("query", "tables"),
            child("index", "tables"),
        ];
        tasks.extend((0..8).map(|i| child(&format!("done{i}"), "old")));
        for moved in 0..=3 {
            let rows = nested(&tasks, &HashSet::new(), SessionTreeRank::Root);
            let nesting = |name| {
                rows.iter()
                    .find(|row| row.task.id == id(name))
                    .unwrap()
                    .nesting
            };
            assert_eq!(rows.len(), 15);
            assert_eq!(nesting("old").direct_child_count, 11 - moved);
            assert_eq!(nesting("new").direct_child_count, moved);
            assert_eq!(nesting("tables").direct_child_count, 2);
            assert_eq!(nesting("tables").depth, 1);
            assert_eq!(nesting("query").depth, 2);
            assert_eq!(nesting("index").depth, 2);
            if moved < 3 {
                tasks[2 + moved].delegated_from_id = Some(id("new"));
            }
        }
        let folded = nested(&tasks, &collapsed(&["new"]), SessionTreeRank::Root);
        let new = folded.iter().find(|row| row.task.id == id("new")).unwrap();
        assert_eq!(new.nesting.direct_child_count, 3);
        assert_eq!(new.nesting.descendant_count, 5);
        assert_eq!(folded.len(), 10);
    }

    #[test]
    fn keeps_a_session_at_the_top_level_when_its_delegator_is_not_listed() {
        let rows = nested(
            &[child("b", "archived-parent"), task("a")],
            &HashSet::new(),
            SessionTreeRank::Root,
        );
        assert_eq!(outline(&rows), ["b", "a"]);
    }

    #[test]
    fn does_not_nest_forks() {
        let fork = Task {
            forked_from_title: Some("a".into()),
            ..task("f")
        };
        let rows = nested(&[task("a"), fork], &HashSet::new(), SessionTreeRank::Root);
        assert_eq!(outline(&rows), ["a", "f"]);
    }

    #[test]
    fn keeps_sessions_on_a_delegation_cycle_visible_as_top_level_rows() {
        let rows = nested(
            &[
                child("a", "b"),
                child("b", "a"),
                child("c", "a"),
                child("self", "self"),
            ],
            &HashSet::new(),
            SessionTreeRank::Root,
        );
        assert_eq!(outline(&rows), ["a", "  c", "b", "self"]);
    }

    #[test]
    fn orders_each_level_by_the_earliest_member_of_its_subtree_under_subtree_rank() {
        // Input is recency-ordered: the newest activity in a's tree is its child.
        let tasks = [child("b", "a"), task("x"), task("a")];
        assert_eq!(
            outline(&nested(&tasks, &HashSet::new(), SessionTreeRank::Subtree)),
            ["a", "  b", "x"]
        );
        assert_eq!(
            outline(&nested(&tasks, &HashSet::new(), SessionTreeRank::Root)),
            ["x", "a", "  b"]
        );
    }

    #[test]
    fn hides_the_subtree_of_a_collapsed_session_and_reports_what_it_hides() {
        let blocked = Task {
            awaiting_input: true,
            ..child("c", "b")
        };
        let rows = nested(
            &[task("a"), child("b", "a"), blocked],
            &collapsed(&["a"]),
            SessionTreeRank::Root,
        );
        assert_eq!(outline(&rows), ["a"]);
        assert_eq!(
            rows[0].nesting,
            SessionNesting {
                depth: 0,
                direct_child_count: 1,
                descendant_count: 2,
                expanded: false,
                shown_running_children: 0,
                hidden_needs_input: true,
            }
        );
    }

    #[test]
    fn ignores_a_collapse_entry_on_a_session_with_nothing_nested() {
        let rows = nested(&[task("a")], &collapsed(&["a"]), SessionTreeRank::Root);
        assert!(!rows[0].nesting.expanded);
        assert!(!rows[0].nesting.hidden_needs_input);
    }

    #[test]
    fn counts_running_children_only_while_they_are_shown() {
        let running = Task {
            active_session_id: Some(Uuid::from_u128(3)),
            ..child("b", "a")
        };
        let tasks = [task("a"), running, child("c", "a")];
        let shown = nested(&tasks, &HashSet::new(), SessionTreeRank::Root);
        assert_eq!(shown[0].nesting.shown_running_children, 1);
        let hidden = nested(&tasks, &collapsed(&["a"]), SessionTreeRank::Root);
        assert_eq!(hidden[0].nesting.shown_running_children, 0);
    }

    /// What a row not nested under its delegator says under its title.
    fn shown<'a>(
        task: &'a Task,
        project: Option<&'a str>,
        summary_line: bool,
    ) -> Option<SessionSubline<'a>> {
        session_subline(task, task_activity(task), project, false, summary_line)
    }

    #[test]
    fn a_running_session_shows_its_note_even_over_a_summary() {
        let running = Task {
            note: Some("running tests".into()),
            last_summary: Some("fixed it".into()),
            active_session_id: Some(Uuid::from_u128(95)),
            ..task("a")
        };
        assert_eq!(
            shown(&running, None, true),
            Some(SessionSubline::Note("running tests"))
        );
    }

    #[test]
    fn an_idle_session_prefers_the_outcome_of_its_last_run() {
        let idle = Task {
            note: Some("running tests".into()),
            last_summary: Some("fixed it".into()),
            ..task("a")
        };
        assert_eq!(
            shown(&idle, None, true),
            Some(SessionSubline::Summary("fixed it"))
        );
    }

    #[test]
    fn the_note_stands_in_until_a_run_finishes() {
        let noted = Task {
            note: Some("waiting on review".into()),
            ..task("a")
        };
        assert_eq!(
            shown(&noted, Some("repo"), true),
            Some(SessionSubline::Note("waiting on review"))
        );
    }

    #[test]
    fn the_relation_comes_first_then_the_summary_then_the_project() {
        let forked = Task {
            last_summary: Some("Done".into()),
            note: Some("waiting on review".into()),
            forked_from_title: Some("Parent".into()),
            delegated_from_title: Some("Lead".into()),
            ..task("a")
        };
        assert_eq!(
            shown(&forked, Some("repo"), true),
            Some(SessionSubline::Forked("Parent"))
        );
        let delegated = Task {
            last_summary: Some("Done".into()),
            delegated_from_title: Some("Lead".into()),
            ..task("a")
        };
        assert_eq!(
            shown(&delegated, Some("repo"), true),
            Some(SessionSubline::Delegated("Lead"))
        );
        let summarized = Task {
            last_summary: Some("Done".into()),
            ..task("a")
        };
        assert_eq!(
            shown(&summarized, Some("repo"), true),
            Some(SessionSubline::Summary("Done"))
        );
        assert_eq!(
            shown(&task("a"), Some("repo"), true),
            Some(SessionSubline::Project("repo"))
        );
        assert_eq!(shown(&task("a"), None, true), None);
    }

    #[test]
    fn without_the_summary_line_only_the_relation_shows() {
        let forked = Task {
            last_summary: Some("Done".into()),
            forked_from_title: Some("Parent".into()),
            ..task("a")
        };
        assert_eq!(
            shown(&forked, Some("repo"), false),
            Some(SessionSubline::Forked("Parent"))
        );
        let delegated = Task {
            delegated_from_title: Some("Lead".into()),
            ..task("a")
        };
        assert_eq!(
            shown(&delegated, Some("repo"), false),
            Some(SessionSubline::Delegated("Lead"))
        );
        let summarized = Task {
            last_summary: Some("Done".into()),
            note: Some("waiting on review".into()),
            ..task("a")
        };
        assert_eq!(shown(&summarized, Some("repo"), false), None);
    }

    #[test]
    fn subline_drops_the_delegator_when_the_row_already_sits_under_it() {
        let delegated = Task {
            delegated_from_title: Some("Lead".into()),
            ..task("a")
        };
        assert_eq!(
            session_subline(&delegated, task_activity(&delegated), None, true, true),
            None
        );
        assert_eq!(relation_subline(&delegated, true), None);
        let forked = Task {
            forked_from_title: Some("Parent".into()),
            ..delegated
        };
        assert_eq!(
            session_subline(&forked, task_activity(&forked), None, true, false),
            Some(SessionSubline::Forked("Parent"))
        );
    }
}
