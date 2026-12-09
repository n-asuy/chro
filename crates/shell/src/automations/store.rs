//! The automation list, shared by the left panel, the automations tab, the
//! session tree and header, the inbox and the edge toolbar. One list rather
//! than a request per row: the tree asks "is this session an automation's,
//! is it quiet?" for every row.
//!
//! Every change refetches the list afterwards, so what the UI shows is the
//! server's word, never a local guess.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use backend_protocol::{
    Automation, AutomationList, AutomationOutcome, AutomationRun, Task, TaskId,
};

use super::list::{automations_by_session, enabled_automation_count, runs_by_session};

#[derive(Debug, Default)]
pub(crate) struct AutomationsState {
    /// The first answer has arrived.
    loaded: bool,
    error: Option<String>,
    list: AutomationList,
    by_session: HashMap<TaskId, usize>,
    run_by_session: HashMap<TaskId, usize>,
    quiet: HashSet<TaskId>,
    refresh: RefreshGate,
    /// Read marks already handed to the server (see [`super::read`]).
    sent_reads: HashSet<String>,
    /// The task run state the list was last refreshed for.
    run_signature: Option<u64>,
    /// Bumps whenever the automations themselves change, so views derived
    /// from them (the tab's grouped rows) rebuild only then.
    revision: u64,
}

impl AutomationsState {
    pub(crate) fn loaded(&self) -> bool {
        self.loaded
    }

    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn automations(&self) -> &[Automation] {
        &self.list.automations
    }

    pub(crate) fn session_runs(&self) -> &[AutomationRun] {
        &self.list.session_runs
    }

    pub(crate) fn automation(&self, id: backend_protocol::AutomationId) -> Option<&Automation> {
        self.list
            .automations
            .iter()
            .find(|automation| automation.id == id)
    }

    /// The automation a session belongs to, if any.
    pub(crate) fn for_session(&self, task_id: TaskId) -> Option<&Automation> {
        self.by_session
            .get(&task_id)
            .and_then(|index| self.list.automations.get(*index))
    }

    /// The session's latest automation run, if any.
    pub(crate) fn run_for_session(&self, task_id: TaskId) -> Option<&AutomationRun> {
        self.run_by_session
            .get(&task_id)
            .and_then(|index| self.list.session_runs.get(*index))
    }

    /// Whether the session's last automation run stays out of the inbox: the
    /// session then reads as viewed.
    pub(crate) fn is_quiet(&self, task_id: TaskId) -> bool {
        self.quiet.contains(&task_id)
    }

    pub(crate) fn quiet_session_ids(&self) -> &HashSet<TaskId> {
        &self.quiet
    }

    pub(crate) fn enabled_count(&self) -> usize {
        enabled_automation_count(&self.list.automations)
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn apply(&mut self, list: AutomationList) {
        if !self.loaded || self.list.automations != list.automations {
            self.revision = self.revision.wrapping_add(1);
        }
        self.by_session = automations_by_session(&list.automations);
        self.run_by_session = runs_by_session(&list.session_runs);
        self.quiet = list.quiet_session_ids.iter().copied().collect();
        self.list = list;
        self.loaded = true;
        self.error = None;
    }

    /// A failed fetch keeps the last list on screen.
    pub(crate) fn fail(&mut self, error: String) {
        self.loaded = true;
        self.error = Some(error);
    }

    pub(crate) fn refresh_gate(&mut self) -> &mut RefreshGate {
        &mut self.refresh
    }

    /// Records a read mark as sent; `false` if it already was.
    pub(crate) fn begin_read(&mut self, key: &str) -> bool {
        self.sent_reads.insert(key.to_owned())
    }

    /// A read the server refused is tried again later.
    pub(crate) fn forget_read(&mut self, key: &str) {
        self.sent_reads.remove(key);
    }

    /// Whether `tasks` show a run starting or ending since the last call: an
    /// automation's last result and next run change exactly then. The first
    /// call always answers yes.
    pub(crate) fn runs_changed(&mut self, tasks: &[Task]) -> bool {
        let signature = run_signature(tasks);
        let changed = self.run_signature != Some(signature);
        self.run_signature = Some(signature);
        changed
    }

    /// Whether to tell the user now that `task_id`'s run ended, after
    /// `attempt` (from 1) looks at the list. See [`QuietCheck`].
    pub(crate) fn quiet_check(&self, task_id: TaskId, attempt: u32) -> QuietCheck {
        let settling = self
            .run_for_session(task_id)
            .is_some_and(|run| run.outcome == AutomationOutcome::Running);
        if settling && attempt < SETTLE_ATTEMPTS {
            QuietCheck::Wait
        } else if self.is_quiet(task_id) {
            QuietCheck::Quiet
        } else {
            QuietCheck::Tell
        }
    }

    /// Whether a run that ended has to wait for the list before the user is
    /// told: only while there are automations at all.
    pub(crate) fn tells_at_once(&self) -> bool {
        self.list.automations.is_empty()
    }
}

/// The server settles a run's outcome shortly after its turn ends.
pub(crate) const SETTLE_RETRY: std::time::Duration = std::time::Duration::from_secs(1);
pub(crate) const SETTLE_ATTEMPTS: u32 = 20;
/// Runs starting and ending within this window share one refetch.
pub(crate) const REFRESH_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(400);

/// What to do with a notification for a session's ended run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QuietCheck {
    /// Tell the user.
    Tell,
    /// The run stays out of the inbox: say nothing.
    Quiet,
    /// The run's outcome is not settled yet: refresh and look again.
    Wait,
}

/// One token per session run state: it changes exactly when a run starts or
/// stops somewhere.
fn run_signature(tasks: &[Task]) -> u64 {
    let mut runs: Vec<_> = tasks
        .iter()
        .map(|task| (task.id, task.active_session_id))
        .collect();
    runs.sort();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    runs.hash(&mut hasher);
    hasher.finish()
}

/// A refresh asked for while one is in flight runs once more after it, so the
/// last answer always reflects the last change.
#[derive(Debug, Default)]
pub(crate) struct RefreshGate {
    inflight: bool,
    again: bool,
}

impl RefreshGate {
    /// `true`: start a fetch now. `false`: one is in flight and will repeat.
    pub(crate) fn begin(&mut self) -> bool {
        if self.inflight {
            self.again = true;
            return false;
        }
        self.inflight = true;
        true
    }

    /// A fetch finished. `true`: fetch again, a change came in meanwhile.
    pub(crate) fn finish(&mut self) -> bool {
        if std::mem::take(&mut self.again) {
            return true;
        }
        self.inflight = false;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::super::list::tests::{automation, id, run};
    use super::*;

    fn list() -> AutomationList {
        let mut running = run();
        running.session_id = Some(id(102));
        running.outcome = AutomationOutcome::Running;
        let mut second = automation();
        second.id = id(2);
        second.session_id = Some(id(102));
        second.session_ids = vec![id(102)];
        second.enabled = false;
        AutomationList {
            automations: vec![automation(), second],
            quiet_session_ids: vec![id(101)],
            session_runs: vec![run(), running],
        }
    }

    #[test]
    fn a_list_answers_per_session_questions() {
        let mut state = AutomationsState::default();
        assert!(!state.loaded());
        state.apply(list());
        assert!(state.loaded());
        assert_eq!(state.for_session(id(101)).map(|a| a.id), Some(id(1)));
        assert_eq!(state.for_session(id(102)).map(|a| a.id), Some(id(2)));
        assert_eq!(state.for_session(id(999)), None);
        assert_eq!(
            state.run_for_session(id(102)).unwrap().outcome,
            AutomationOutcome::Running
        );
        assert!(state.is_quiet(id(101)));
        assert!(!state.is_quiet(id(102)));
        assert_eq!(state.enabled_count(), 1);
    }

    #[test]
    fn the_revision_moves_only_when_the_automations_change() {
        let mut state = AutomationsState::default();
        let initial = state.revision();
        state.apply(list());
        let loaded = state.revision();
        assert_ne!(loaded, initial, "the first answer is a change");
        state.apply(list());
        state.fail("offline".into());
        assert_eq!(state.revision(), loaded, "the same list again");
        let mut renamed = list();
        renamed.automations[0].name = "Renamed".into();
        state.apply(renamed);
        assert_ne!(state.revision(), loaded);
    }

    #[test]
    fn a_failed_refresh_keeps_the_last_list() {
        let mut state = AutomationsState::default();
        state.apply(list());
        state.fail("offline".into());
        assert_eq!(state.error(), Some("offline"));
        assert_eq!(state.automations().len(), 2);
        state.apply(list());
        assert_eq!(state.error(), None);
    }

    #[test]
    fn a_refresh_asked_for_in_flight_runs_once_more_after_it() {
        let mut gate = RefreshGate::default();
        assert!(gate.begin());
        assert!(!gate.begin());
        assert!(!gate.begin());
        assert!(gate.finish(), "the queued requests collapse into one");
        assert!(!gate.finish());
        assert!(gate.begin(), "a request after the last fetch starts anew");
    }

    #[test]
    fn a_run_that_ended_is_told_unless_it_stays_quiet() {
        let mut state = AutomationsState::default();
        assert!(state.tells_at_once(), "no automations: nothing to wait for");
        state.apply(list());
        assert!(!state.tells_at_once());
        assert_eq!(state.quiet_check(id(101), 1), QuietCheck::Quiet);
        assert_eq!(state.quiet_check(id(555), 1), QuietCheck::Tell);
        assert_eq!(state.quiet_check(id(102), 1), QuietCheck::Wait);
        assert_eq!(
            state.quiet_check(id(102), SETTLE_ATTEMPTS),
            QuietCheck::Tell,
            "a run that never settles is told rather than lost"
        );
    }

    #[test]
    fn a_read_mark_is_sent_once_and_again_after_a_failure() {
        let mut state = AutomationsState::default();
        assert!(state.begin_read("a:1"));
        assert!(!state.begin_read("a:1"));
        state.forget_read("a:1");
        assert!(state.begin_read("a:1"));
    }
}
