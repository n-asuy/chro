//! Native cloud access, session location, waiting-result and machine-menu
//! state. Credentials stay on the server.
#[cfg(test)]
mod tests {
    use super::*;
    use backend_protocol::RunId;
    use server_contract::{AgentSignInFlow as AgentFlow, AgentSignInPrompt as AgentPrompt};

    fn status(signed_in: bool, busy: bool) -> CloudStatus {
        CloudStatus {
            configured: true,
            signed_in,
            busy,
            email: signed_in.then(|| "developer@example.test".into()),
            ..Default::default()
        }
    }

    #[test]
    fn cancellation_ignores_late_login_and_waits_for_confirmation() {
        let mut access = CloudAccess::default();
        access.apply(0, Ok(status(false, false)));
        let login = access.begin(AccessAction::Login).unwrap();
        let cancel = access.begin(AccessAction::Cancel).unwrap();
        assert!(access.busy());
        assert!(!access.apply(login, Ok(status(true, false))));
        access.apply(cancel, Ok(status(false, false)));
        assert!(!access.enabled());
        assert!(!access.busy());
    }

    #[test]
    fn expired_access_cannot_be_enabled_by_a_developer_override() {
        let mut access = CloudAccess::default();
        access.apply(0, Ok(status(true, false)));
        assert!(access.enabled());
        assert!(access.allows_sessions(Some(true), true));
        assert!(!access.allows_sessions(Some(false), true));
        assert!(access.allows_sessions(Some(false), false));
        access.apply(0, Ok(status(false, false)));
        assert!(!access.enabled());
        assert!(!access.allows_sessions(Some(true), true));
        assert!(access.status.email.is_none());
    }

    #[test]
    fn failed_sign_out_keeps_the_account_and_failed_cancel_blocks_retry() {
        let mut access = CloudAccess::default();
        access.apply(0, Ok(status(true, false)));
        let logout = access.begin(AccessAction::Logout).unwrap();
        assert!(access.enabled());
        access.apply(logout, Err("offline".into()));
        assert!(access.enabled());
        assert_eq!(access.error, Some(T::CloudSignInUnreachable));
        access.apply(logout, Ok(status(false, false)));
        let login = access.begin(AccessAction::Login).unwrap();
        access.apply(login, Ok(status(false, true)));
        let cancel = access.begin(AccessAction::Cancel).unwrap();
        access.apply(cancel, Err("offline".into()));
        assert!(access.busy());
        assert!(access.begin(AccessAction::Login).is_none());
        access.apply(cancel, Ok(status(false, false)));
        assert!(access.begin(AccessAction::Login).is_some());
    }

    #[test]
    fn errors_keep_unconfigured_and_unreachable_distinct() {
        let mut access = CloudAccess::default();
        access.apply(0, Err("offline".into()));
        assert_eq!(access.configured, None);
        assert_eq!(access.error, Some(T::CloudSignInUnreachable));
        access.apply(
            0,
            Ok(CloudStatus {
                error: Some("not_configured".into()),
                ..Default::default()
            }),
        );
        assert_eq!(access.configured, Some(false));
        assert_eq!(access.error, Some(T::CloudUnavailable));
        for (code, key) in [
            ("not_allowed", T::CloudAccountRefused),
            ("timed_out", T::CloudSignInTimeout),
            ("cancelled", T::CloudSignInCancelled),
            ("failed", T::CloudSignInFailed),
        ] {
            access.apply(
                0,
                Ok(CloudStatus {
                    error: Some(code.into()),
                    ..Default::default()
                }),
            );
            assert_eq!(access.error, Some(key));
        }
    }

    #[test]
    fn a_redacted_sign_in_link_does_not_disable_the_account() {
        let status: CloudStatus = serde_json::from_value(serde_json::json!({
            "configured":true,"signed_in":true,"email":"fake@example.test"
        }))
        .unwrap();
        let mut access = CloudAccess::default();
        access.apply(0, Ok(status));
        assert!(access.enabled());
        assert!(access.status.sign_in_url.is_none());
    }

    #[test]
    fn an_agent_page_opens_once_only_for_a_locally_started_flow() {
        let mut machine = SharedVm::default();
        let agent = AgentStatus {
            agent: "claude".into(),
            signed_in: false,
            flow: Some(AgentFlow {
                phase: "waiting".into(),
                prompt: Some(AgentPrompt {
                    url: "https://example.test/login".into(),
                    user_code: None,
                    needs_code: true,
                }),
                error: None,
            }),
        };
        assert!(machine.apply_agents(vec![agent.clone()]).is_empty());
        machine.open_pages.insert("claude".into());
        assert_eq!(
            machine.apply_agents(vec![agent.clone()]),
            vec!["https://example.test/login"]
        );
        assert!(machine.apply_agents(vec![agent]).is_empty());
        assert!(machine.polling());
    }

    #[test]
    fn confirmation_is_bound_to_the_snapshot_and_its_permissions() {
        let mut vm = SharedVm::default();
        let mut view = CloudVmView {
            state: CloudVmState::Ready,
            revision: 8,
            can_reset: true,
            ..Default::default()
        };
        vm.apply(view.clone());
        let confirmed = Some(VmConfirm::Reset { acknowledged: true });
        vm.confirm = confirmed;
        view.monthly_usage.used_seconds += 1;
        vm.apply(view.clone());
        assert_eq!(vm.confirm, confirmed);
        view.revision += 1;
        vm.apply(view.clone());
        assert_eq!(vm.confirm, None);
        vm.confirm = confirmed;
        view.can_reset = false;
        vm.apply(view);
        assert_eq!(vm.confirm, None);
    }

    #[test]
    fn local_sessions_never_offer_the_cloud_machine_menu() {
        let machine = SessionLocation::default();
        assert!(!machine.cloud());
    }

    #[test]
    fn vm_polling_and_attention_are_scoped_to_live_state_and_selected_agent() {
        let mut vm = SharedVm::default();
        let mut view = CloudVmView {
            state: CloudVmState::Ready,
            agents: Some(vec![
                serde_json::json!({"agent":"claude","signed_in":true}),
                serde_json::json!({"agent":"codex","signed_in":false}),
            ]),
            ..Default::default()
        };
        vm.apply(view.clone());
        assert!(vm.needs_sign_in("codex"));
        assert!(!vm.needs_sign_in("claude"));
        assert!(!vm.polling());
        vm.confirm = Some(VmConfirm::Reset { acknowledged: true });
        for state in [
            CloudVmState::Starting,
            CloudVmState::Resizing,
            CloudVmState::Stopping,
        ] {
            view.state = state;
            vm.apply(view.clone());
            assert!(vm.polling());
            assert!(!vm.needs_sign_in("codex"));
            assert_eq!(vm.confirm, None);
        }
        view.state = CloudVmState::Sleeping;
        vm.apply(view);
        assert!(!vm.polling());
        assert!(vm.agents.is_none());
        vm.clear();
        assert!(vm.view.is_none());
        assert_ne!(vm.generation, 0);
    }

    fn waiting(run: u128) -> CloudWaitingResult {
        serde_json::from_value(serde_json::json!({
            "task_run_id": uuid::Uuid::from_u128(run),
            "task_id": uuid::Uuid::from_u128(1),
            "outcome": "diverged",
        }))
        .unwrap()
    }

    #[test]
    fn the_result_notice_shows_nothing_until_a_result_waits() {
        let mut notice = CloudResultNotice::default();
        assert_eq!(notice.view(), NoticeView::Hidden);
        let look = notice.observe_turns("r1:completed".into()).unwrap();
        notice.apply_waiting(look, Ok(None));
        assert_eq!(notice.view(), NoticeView::Hidden);
        assert!(notice.choose(CloudResultChoice::Merge).is_none());
    }

    #[test]
    fn the_result_notice_sends_the_choice_picked_and_closes() {
        let mut notice = CloudResultNotice::default();
        let look = notice.observe_turns("r1:completed".into()).unwrap();
        notice.apply_waiting(look, Ok(Some(waiting(7))));
        assert_eq!(
            notice.view(),
            NoticeView::Waiting {
                busy: None,
                error: None
            }
        );
        let (run, revision) = notice.choose(CloudResultChoice::Merge).unwrap();
        assert_eq!(run, RunId::from_uuid(uuid::Uuid::from_u128(7)));
        assert_eq!(
            notice.view(),
            NoticeView::Waiting {
                busy: Some(CloudResultChoice::Merge),
                error: None
            }
        );
        assert!(notice.choose(CloudResultChoice::Keep).is_none());
        notice.apply_resolution(
            revision,
            Ok(CloudResolution {
                outcome: "merged".into(),
                conflicts: vec![],
            }),
        );
        assert_eq!(notice.view(), NoticeView::Hidden);
    }

    #[test]
    fn the_result_notice_names_the_files_a_merge_left_in_conflict_until_dismissed() {
        let mut notice = CloudResultNotice::default();
        let look = notice.observe_turns("r1:completed".into()).unwrap();
        notice.apply_waiting(look, Ok(Some(waiting(7))));
        let (_, revision) = notice.choose(CloudResultChoice::Merge).unwrap();
        notice.apply_resolution(
            revision,
            Ok(CloudResolution {
                outcome: "merged".into(),
                conflicts: vec!["a.txt".into(), "b.txt".into()],
            }),
        );
        assert_eq!(
            notice.view(),
            NoticeView::Conflicts(&["a.txt".to_string(), "b.txt".to_string()])
        );
        notice.dismiss_conflicts();
        assert_eq!(notice.view(), NoticeView::Hidden);
    }

    #[test]
    fn a_failed_choice_keeps_the_result_and_explains_why() {
        let mut notice = CloudResultNotice::default();
        let look = notice.observe_turns("r1:completed".into()).unwrap();
        notice.apply_waiting(look, Ok(Some(waiting(7))));
        let (_, revision) = notice.choose(CloudResultChoice::Replace).unwrap();
        notice.apply_resolution(revision, Err("offline".into()));
        assert_eq!(
            notice.view(),
            NoticeView::Waiting {
                busy: None,
                error: Some(T::CloudResultFailed)
            }
        );
        let (_, revision) = notice.choose(CloudResultChoice::Replace).unwrap();
        notice.apply_resolution(
            revision,
            Err("bad request: Choose what to do with the cloud result before sending another message".into()),
        );
        assert_eq!(
            notice.view(),
            NoticeView::Waiting {
                busy: None,
                error: Some(T::CloudErrorResultWaiting)
            }
        );
    }

    #[test]
    fn the_result_notice_looks_again_only_when_the_session_turns_change() {
        let mut notice = CloudResultNotice::default();
        let first = notice.observe_turns("r1:running".into()).unwrap();
        assert!(notice.observe_turns("r1:running".into()).is_none());
        let second = notice.observe_turns("r1:completed".into()).unwrap();
        // A look that started before the turns changed is stale.
        assert!(!notice.apply_waiting(first, Ok(Some(waiting(7)))));
        assert_eq!(notice.view(), NoticeView::Hidden);
        assert!(notice.apply_waiting(second, Ok(Some(waiting(7)))));
        assert!(matches!(notice.view(), NoticeView::Waiting { .. }));
        // Looking again hides the old result until the answer comes back.
        notice
            .observe_turns("r1:completed,r2:running".into())
            .unwrap();
        assert_eq!(notice.view(), NoticeView::Hidden);
    }

    #[test]
    fn turns_key_changes_when_a_turn_starts_or_ends() {
        let pairs = |items: &[(u128, &str)]| {
            turns_key(
                items
                    .iter()
                    .map(|(id, status)| (RunId::from_uuid(uuid::Uuid::from_u128(*id)), *status)),
            )
        };
        let running = pairs(&[(1, "running")]);
        assert_ne!(running, pairs(&[(1, "completed")]));
        assert_ne!(
            pairs(&[(1, "completed")]),
            pairs(&[(1, "completed"), (2, "pending")])
        );
        assert_eq!(running, pairs(&[(1, "running")]));
    }

    #[test]
    fn the_location_menu_shows_nothing_until_the_location_is_known() {
        let mut machine = SessionLocation::default();
        assert_eq!(machine.location, None);
        machine.set_location(ExecutionLocation::Computer);
        assert_eq!(machine.location, Some(ExecutionLocation::Computer));
        assert!(!machine.cloud());
    }

    #[test]
    fn a_session_moves_to_cloud_and_back_between_turns() {
        let mut machine = SessionLocation::default();
        machine.set_location(ExecutionLocation::Computer);
        assert_eq!(
            machine.begin_move(ExecutionLocation::Cloud, false, false),
            MoveStart::Request(1)
        );
        assert_eq!(machine.moving, Some(ExecutionLocation::Cloud));
        assert!(machine.apply_move(1, ExecutionLocation::Cloud, Ok(())));
        assert!(machine.cloud());
        assert_eq!(machine.moving, None);
        assert_eq!(
            machine.begin_move(ExecutionLocation::Cloud, false, false),
            MoveStart::AlreadyThere
        );
        let revision = match machine.begin_move(ExecutionLocation::Computer, false, false) {
            MoveStart::Request(revision) => revision,
            other => panic!("{other:?}"),
        };
        assert!(machine.apply_move(revision, ExecutionLocation::Computer, Ok(())));
        assert!(!machine.cloud());
    }

    #[test]
    fn a_session_does_not_move_during_a_turn_or_to_cloud_with_a_local_agent() {
        let mut machine = SessionLocation::default();
        machine.set_location(ExecutionLocation::Computer);
        assert_eq!(
            machine.begin_move(ExecutionLocation::Cloud, true, false),
            MoveStart::Refused
        );
        assert_eq!(
            machine.begin_move(ExecutionLocation::Cloud, false, true),
            MoveStart::Refused
        );
        assert_eq!(machine.moving, None);
    }

    #[test]
    fn a_failed_move_stays_put_and_explains_why() {
        let mut machine = SessionLocation::default();
        machine.set_location(ExecutionLocation::Computer);
        let MoveStart::Request(revision) =
            machine.begin_move(ExecutionLocation::Cloud, false, false)
        else {
            panic!("move");
        };
        machine.apply_move(
            revision,
            ExecutionLocation::Cloud,
            Err("Sign in to Cloud first".into()),
        );
        assert!(!machine.cloud());
        assert_eq!(machine.move_error, Some(T::CloudErrorSignInFirst));
        let MoveStart::Request(revision) =
            machine.begin_move(ExecutionLocation::Cloud, false, false)
        else {
            panic!("move");
        };
        assert_eq!(machine.move_error, None);
        machine.apply_move(revision, ExecutionLocation::Cloud, Err("offline".into()));
        assert_eq!(machine.move_error, Some(T::CloudErrorFailed));
    }

    #[test]
    fn the_cloud_option_names_an_agent_that_runs_only_here() {
        use ui_core::i18n::Locale;
        assert_eq!(
            cloud_option_hint(Locale::En, None),
            Locale::En.original_text(T::CloudDefaultEnvironment)
        );
        assert_eq!(
            cloud_option_hint(Locale::En, Some("Hermes")),
            "Hermes: This computer only"
        );
        assert_eq!(
            cloud_option_hint(Locale::Ja, Some("Hermes")),
            "Hermes: このコンピュータのみ"
        );
    }
}

use server_contract::{
    AgentSignInStatus as AgentStatus, CloudStatus, CloudVmSize, CloudVmState, CloudVmView,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessAction {
    /// Passive startup/periodic status: respect the persisted beta switch.
    Poll,
    Refresh,
    Login,
    Cancel,
    Logout,
}
pub use backend_protocol::ExecutionLocation;
use backend_protocol::{CloudResolution, CloudResultChoice, CloudWaitingResult, RunId};

use std::collections::{HashMap, HashSet};
use ui_core::i18n::TranslationKey as T;

#[derive(Default)]
pub struct CloudAccess {
    pub revision: u64,
    pub configured: Option<bool>,
    pub status: CloudStatus,
    pub error: Option<T>,
    pub pending: Option<AccessAction>,
}
impl CloudAccess {
    pub fn allows_sessions(&self, developer_override: Option<bool>, debug_build: bool) -> bool {
        self.enabled() && (!debug_build || developer_override.unwrap_or(true))
    }

    pub fn enabled(&self) -> bool {
        self.status.signed_in
            && !matches!(
                self.pending,
                Some(AccessAction::Login | AccessAction::Cancel)
            )
    }
    pub fn busy(&self) -> bool {
        self.status.busy || self.pending.is_some()
    }
    pub fn begin(&mut self, action: AccessAction) -> Option<u64> {
        if action == AccessAction::Login && (self.busy() || self.configured != Some(true)) {
            return None;
        }
        self.revision += 1;
        self.pending = Some(action);
        self.error = None;
        if action == AccessAction::Login {
            self.status = CloudStatus {
                configured: true,
                busy: true,
                ..Default::default()
            };
        }
        Some(self.revision)
    }
    pub fn apply(&mut self, revision: u64, result: Result<CloudStatus, String>) -> bool {
        if self.revision != revision {
            return false;
        }
        let action = self.pending.take();
        match result {
            Ok(status) => {
                self.configured = Some(status.configured);
                self.error = status
                    .error
                    .as_ref()
                    .map(|error| sign_in_error(error.as_str().unwrap_or("failed")));
                self.status = status;
                if action == Some(AccessAction::Cancel) && self.error.is_none() {
                    self.error = Some(T::CloudSignInCancelled);
                }
            }
            Err(_) => {
                // Failed cancellation remains busy until a later status confirms it.
                if action == Some(AccessAction::Cancel) {
                    self.pending = action;
                }
                if action != Some(AccessAction::Logout) {
                    self.status.signed_in = false;
                    self.status.email = None;
                }
                self.error = Some(T::CloudSignInUnreachable);
            }
        }
        true
    }
}
pub fn sign_in_error(code: &str) -> T {
    match code {
        "not_configured" => T::CloudUnavailable,
        "unreachable" => T::CloudSignInUnreachable,
        "cancelled" => T::CloudSignInCancelled,
        "timed_out" => T::CloudSignInTimeout,
        "not_allowed" => T::CloudAccountRefused,
        _ => T::CloudSignInFailed,
    }
}

/// What asking to move a session between this computer and Cloud leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveStart {
    /// The session already runs there; the menu just closes.
    AlreadyThere,
    /// Not now: a turn runs, a move is under way, the location is not known
    /// yet, or the session's agent cannot run in Cloud.
    Refused,
    /// Send the move, tagged with this revision.
    Request(u64),
}

/// The session location and screen route remain task-specific.
#[derive(Default)]
pub struct SessionLocation {
    /// Unknown until the server answers; the location menu waits for it.
    pub location: Option<ExecutionLocation>,
    pub moving: Option<ExecutionLocation>,
    pub move_error: Option<T>,
    move_revision: u64,
    pub opening_screen: bool,
}
impl SessionLocation {
    pub fn cloud(&self) -> bool {
        self.location == Some(ExecutionLocation::Cloud)
    }
    pub fn set_location(&mut self, location: ExecutionLocation) {
        self.location = Some(location);
    }
    /// A session moves only between turns, and to Cloud only with an agent
    /// the cloud machine has.
    pub fn begin_move(
        &mut self,
        to: ExecutionLocation,
        running: bool,
        local_only_agent: bool,
    ) -> MoveStart {
        if self.location == Some(to) {
            return MoveStart::AlreadyThere;
        }
        if running
            || self.location.is_none()
            || self.moving.is_some()
            || to == ExecutionLocation::Cloud && local_only_agent
        {
            return MoveStart::Refused;
        }
        self.move_revision += 1;
        self.moving = Some(to);
        self.move_error = None;
        MoveStart::Request(self.move_revision)
    }
    pub fn apply_move(
        &mut self,
        revision: u64,
        to: ExecutionLocation,
        result: Result<(), String>,
    ) -> bool {
        if revision != self.move_revision {
            return false;
        }
        self.moving = None;
        match result {
            Ok(()) => {
                self.location = Some(to);
            }
            Err(error) => self.move_error = Some(localized_key(&error, T::CloudErrorFailed)),
        }
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmConfirm {
    Sleep,
    Reset { acknowledged: bool },
    Resize(CloudVmSize),
}

#[derive(Default)]
pub struct SharedVm {
    pub view: Option<CloudVmView>,
    pub agents: Option<Vec<AgentStatus>>,
    pub open_pages: HashSet<String>,
    pub confirm: Option<VmConfirm>,
    pub error: Option<T>,
    pub copied: Option<String>,
    // Local request generation is independent of the control plane revision.
    pub generation: u64,
    pub pending: bool,
    pub refresh_after: bool,
}

impl SharedVm {
    pub fn clear(&mut self) {
        *self = Self {
            generation: self.generation + 1,
            ..Self::default()
        };
    }

    pub fn needs_sign_in(&self, agent: &str) -> bool {
        self.view
            .as_ref()
            .is_some_and(|v| v.state == CloudVmState::Ready)
            && self
                .agents
                .iter()
                .flatten()
                .any(|a| a.agent == agent && !a.signed_in)
    }

    pub fn polling(&self) -> bool {
        self.view.as_ref().is_some_and(|v| {
            matches!(
                v.state,
                CloudVmState::Starting | CloudVmState::Stopping | CloudVmState::Resizing
            )
        }) || self
            .agents
            .iter()
            .flatten()
            .any(|a| a.flow.as_ref().is_some_and(|f| f.in_progress()))
    }

    pub fn apply(&mut self, view: CloudVmView) -> Vec<String> {
        if self.view.as_ref().is_none_or(|old| {
            old.revision != view.revision
                || old.instance_id != view.instance_id
                || old.state != view.state
                || old.can_sleep != view.can_sleep
                || old.can_reset != view.can_reset
                || old.sessions != view.sessions
        }) {
            self.confirm = None;
        }
        let agents = view
            .agents
            .as_ref()
            .filter(|_| view.state == CloudVmState::Ready)
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| serde_json::from_value(row.clone()).ok())
                    .collect()
            });
        self.view = Some(view);
        if let Some(agents) = agents {
            self.apply_agents(agents)
        } else {
            self.agents = None;
            self.open_pages.clear();
            Vec::new()
        }
    }

    pub fn apply_agents(&mut self, agents: Vec<AgentStatus>) -> Vec<String> {
        let mut urls = Vec::new();
        for agent in &agents {
            if let Some(flow) = &agent.flow {
                if flow.phase == "waiting" {
                    if let Some(prompt) = &flow.prompt {
                        if self.open_pages.remove(&agent.agent) {
                            urls.push(prompt.url.clone());
                        }
                    }
                }
            }
        }
        self.open_pages.retain(|name| {
            agents
                .iter()
                .any(|a| &a.agent == name && a.flow.as_ref().is_some_and(|f| f.in_progress()))
        });
        self.agents = Some(agents);
        urls
    }
}
/// What the waiting-result notice shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeView<'a> {
    Hidden,
    /// A result waits for one of the three choices.
    Waiting {
        busy: Option<CloudResultChoice>,
        error: Option<T>,
    },
    /// A merge left these files with conflict markers.
    Conflicts(&'a [String]),
}

/// A cloud turn's result that was not applied because the session's files
/// changed while the turn ran. The session takes no new turn until a choice is
/// made; whichever it is, both sides stay recoverable under Git refs.
#[derive(Default)]
pub struct CloudResultNotice {
    turns: Option<String>,
    revision: u64,
    choice_revision: u64,
    waiting: Option<CloudWaitingResult>,
    busy: Option<CloudResultChoice>,
    error: Option<T>,
    conflicts: Vec<String>,
}
impl CloudResultNotice {
    /// Looks again whenever a turn of the session starts or ends. Returns the
    /// revision to tag the lookup with, or `None` when nothing changed.
    pub fn observe_turns(&mut self, key: String) -> Option<u64> {
        if self.turns.as_ref() == Some(&key) {
            return None;
        }
        self.turns = Some(key);
        Some(self.refresh())
    }
    pub fn refresh(&mut self) -> u64 {
        self.revision += 1;
        self.waiting = None;
        self.error = None;
        self.revision
    }
    pub fn apply_waiting(
        &mut self,
        revision: u64,
        result: Result<Option<CloudWaitingResult>, String>,
    ) -> bool {
        if revision != self.revision {
            return false;
        }
        // A failed lookup shows nothing, as when no result waits.
        self.waiting = result.ok().flatten();
        true
    }
    /// The run the choice is about and the revision to tag it with.
    pub fn choose(&mut self, choice: CloudResultChoice) -> Option<(RunId, u64)> {
        if self.busy.is_some() {
            return None;
        }
        let run = self.waiting.as_ref()?.task_run_id;
        self.busy = Some(choice);
        self.error = None;
        self.choice_revision += 1;
        Some((run, self.choice_revision))
    }
    pub fn apply_resolution(&mut self, revision: u64, result: Result<CloudResolution, String>) {
        if revision != self.choice_revision {
            return;
        }
        self.busy = None;
        match result {
            Ok(resolution) => {
                self.conflicts = resolution.conflicts;
                self.waiting = None;
            }
            Err(error) => self.error = Some(localized_key(&error, T::CloudResultFailed)),
        }
    }
    pub fn dismiss_conflicts(&mut self) {
        self.conflicts.clear();
    }
    pub fn view(&self) -> NoticeView<'_> {
        if !self.conflicts.is_empty() {
            NoticeView::Conflicts(&self.conflicts)
        } else if self.waiting.is_some() {
            NoticeView::Waiting {
                busy: self.busy,
                error: self.error,
            }
        } else {
            NoticeView::Hidden
        }
    }
}

/// Changes whenever a turn of the session starts or ends.
pub fn turns_key<S: std::fmt::Debug>(runs: impl IntoIterator<Item = (RunId, S)>) -> String {
    runs.into_iter()
        .map(|(id, status)| format!("{id}:{status:?}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// The hint beside the Cloud option: the environment, or why the session's
/// agent cannot go there.
pub fn cloud_option_hint(locale: ui_core::i18n::Locale, local_only_agent: Option<&str>) -> String {
    match local_only_agent {
        Some(agent) => format!(
            "{agent}: {}",
            locale.original_text(T::CloudAgentComputerOnly)
        ),
        None => locale.original_text(T::CloudDefaultEnvironment).into(),
    }
}

#[derive(Default)]
pub struct CloudUi {
    pub access: CloudAccess,
    pub vm: SharedVm,
    pub session_locations: HashMap<backend_protocol::TaskId, SessionLocation>,
    pub notices: HashMap<backend_protocol::TaskId, CloudResultNotice>,
    pub locations: HashMap<workspace::TabId, ExecutionLocation>,
    pub menu: Option<backend_protocol::TaskId>,
    pub menu_height: f32,
    pub location_menu: Option<backend_protocol::TaskId>,
    pub codes: HashMap<String, gpui::Entity<crate::prompt_input::PromptInput>>,
    pub started: bool,
    pub copied: bool,
}

pub fn message_key(message: &str) -> Option<T> {
    let entries = [
        ("Preparing cloud environment", T::CloudPreparing),
        ("Agent is running in Cloud", T::CloudAgentRunning),
        ("Cloud result imported", T::CloudResultImported),
        ("Could not deliver cloud approval", T::CloudErrorApproval),
        (
            "This account cannot use cloud sessions",
            T::CloudAccountRefused,
        ),
        ("Cloud sign-in expired", T::CloudErrorExpired),
        ("Sign in to Cloud first", T::CloudErrorSignInFirst),
        ("Cloud instance limit", T::CloudErrorLimit),
        ("Cannot reach cloud service", T::CloudErrorConnection),
        ("Cloud requires a Git repository", T::CloudErrorRepository),
        ("Cloud image attachments", T::CloudErrorImages),
        (
            "execution location cannot change",
            T::CloudErrorLocationLocked,
        ),
        ("Cloud repository upload failed", T::CloudErrorUpload),
        ("Cloud transfer failed", T::CloudErrorTransfer),
        (
            "files changed while the turn ran in Cloud",
            T::CloudResultKeptAside,
        ),
        (
            "Choose what to do with the cloud result",
            T::CloudErrorResultWaiting,
        ),
        (
            "runs only on this computer, not in Cloud",
            T::CloudErrorAgentLocal,
        ),
        ("files are with its cloud turn", T::CloudErrorFilesHeld),
    ];
    if let Some((_, key)) = entries
        .iter()
        .find(|(pattern, _)| message.contains(pattern))
    {
        return Some(*key);
    }
    if message.contains("Cloud")
        && (message.contains("not configured") || message.contains("audience is missing"))
        || message.contains("Configure CHRO_CLOUD_ACCESS_AUDIENCE")
        || message.contains("Cannot locate cloud configuration")
    {
        return Some(T::CloudErrorConfiguration);
    }
    if message.contains("Cloud")
        && (message.contains("timed out") || message.contains("took too long"))
    {
        return Some(T::CloudErrorTimeout);
    }
    if message.starts_with("Cloud ") || message.starts_with("Unknown cloud ") {
        return Some(T::CloudErrorFailed);
    }
    None
}

/// The localized form of a cloud message, or `fallback` when it is not one
/// the desktop knows.
pub fn localized_key(message: &str, fallback: T) -> T {
    message_key(message).unwrap_or(fallback)
}

#[cfg(test)]
mod message_tests {
    use super::*;
    use ui_core::i18n::Locale;

    #[test]
    fn replayed_cloud_statuses_and_errors_are_localized_in_both_languages() {
        for locale in [Locale::En, Locale::Ja] {
            for (message, key) in [
                ("Preparing cloud environment…", T::CloudPreparing),
                ("Agent is running in Cloud.", T::CloudAgentRunning),
                (
                    "Cloud result imported into this session’s branch.",
                    T::CloudResultImported,
                ),
                (
                    "Cloud sign-in expired. Sign in again.",
                    T::CloudErrorExpired,
                ),
                ("Cloud instance limit reached.", T::CloudErrorLimit),
                ("Cloud requires a Git repository.", T::CloudErrorRepository),
                (
                    "Cloud image attachments are not supported yet.",
                    T::CloudErrorImages,
                ),
                (
                    "Session execution location cannot change.",
                    T::CloudErrorLocationLocked,
                ),
                (
                    "Configure CHRO_CLOUD_ACCESS_AUDIENCE",
                    T::CloudErrorConfiguration,
                ),
                ("Cloud request timed out", T::CloudErrorTimeout),
            ] {
                assert_eq!(message_key(message), Some(key));
                assert!(!locale.original_text(key).is_empty());
            }
        }
        assert_eq!(message_key("ordinary agent reply"), None);
    }

    #[test]
    fn workstate_transfer_messages_are_localized_in_both_languages() {
        for (message, key) in [
            (
                "Cloud transfer failed: fatal: the remote end hung up unexpectedly",
                T::CloudErrorTransfer,
            ),
            (
                "This session’s files changed while the turn ran in Cloud. The result is kept aside until you choose what to do with it.",
                T::CloudResultKeptAside,
            ),
            (
                "bad request: Choose what to do with the cloud result before sending another message",
                T::CloudErrorResultWaiting,
            ),
            (
                "bad request: This agent runs only on this computer, not in Cloud",
                T::CloudErrorAgentLocal,
            ),
            (
                "bad request: This session's files are with its cloud turn. Edit them when the turn ends.",
                T::CloudErrorFilesHeld,
            ),
        ] {
            assert_eq!(message_key(message), Some(key), "{message}");
            for locale in [Locale::En, Locale::Ja] {
                assert!(!locale.original_text(key).is_empty());
            }
        }
        assert_eq!(
            localized_key("unrelated failure", T::CloudResultFailed),
            T::CloudResultFailed
        );
        assert_eq!(
            localized_key("Cloud transfer failed: x", T::CloudResultFailed),
            T::CloudErrorTransfer
        );
    }

    #[test]
    fn workstate_copy_matches_the_pinned_catalog() {
        for (key, english, japanese) in [
            (
                T::CloudResultTitle,
                "Cloud result on hold",
                "Cloud の実行結果を保留中",
            ),
            (
                T::CloudResultMerge,
                "Merge the result with my changes",
                "手元の変更と結果をマージ",
            ),
            (
                T::CloudResultReplace,
                "Replace with the result",
                "結果で置き換え",
            ),
            (T::CloudResultKeep, "Keep my changes", "手元の変更を残す"),
            (T::CloudResultDismiss, "Dismiss", "閉じる"),
            (
                T::CloudAgentComputerOnly,
                "This computer only",
                "このコンピュータのみ",
            ),
        ] {
            assert_eq!(Locale::En.original_text(key), english);
            assert_eq!(Locale::Ja.original_text(key), japanese);
        }
        assert_eq!(
            Locale::En.original_text(T::CloudResultConflicts),
            "Merged. {count} files have conflicts to resolve:"
        );
    }
}
