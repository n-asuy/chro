use serde::{Deserialize, Serialize};
use ui_core::i18n::TranslationKey as T;

use crate::cli_registration::{CliInstallStatus, InstallState};

pub const INSTALL_COMMAND: &str = "npm install -g @chro-ai/cli";
pub const SKILL_DESCRIPTION: &str = "Teaches Claude Code and Codex to hand work to other sessions, wait for them, and answer their approvals through chro.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attention {
    Ready,
    NeedsInstall,
    NeedsRepair,
    NeedsPath,
    Blocked,
    Unsupported,
}

impl Attention {
    pub fn label(self) -> T {
        match self {
            Self::Ready => T::ChroCliStateReady,
            Self::NeedsInstall => T::ChroCliStateNeedsInstall,
            Self::NeedsRepair => T::ChroCliStateNeedsRepair,
            Self::NeedsPath => T::ChroCliStateNeedsPath,
            Self::Blocked => T::ChroCliStateBlocked,
            Self::Unsupported => T::ChroCliStateUnsupported,
        }
    }
    pub fn primary(self) -> Option<T> {
        match self {
            Self::NeedsInstall => Some(T::ChroCliInstall),
            Self::NeedsRepair => Some(T::ChroCliRepair),
            _ => None,
        }
    }
    pub fn needs_attention(self) -> bool {
        !matches!(self, Self::Ready | Self::Unsupported)
    }
}

pub fn attention(status: &CliInstallStatus) -> Attention {
    if !status.supported {
        return Attention::Unsupported;
    }
    match status.state {
        InstallState::Installed if status.path_configured => Attention::Ready,
        InstallState::Installed => Attention::NeedsPath,
        InstallState::NotInstalled => Attention::NeedsInstall,
        InstallState::Stale => Attention::NeedsRepair,
        InstallState::Conflict => Attention::Blocked,
        InstallState::Unsupported => Attention::Unsupported,
    }
}

pub fn can_remove(status: &CliInstallStatus) -> bool {
    status.supported && matches!(status.state, InstallState::Installed | InstallState::Stale)
}

/// Whether onboarding may register the command as a side effect of Continue.
/// Only when there is something to do and doing it is silent: an
/// administrator prompt must come from an explicit click, not from advancing
/// a wizard.
pub fn registers_on_continue(status: &CliInstallStatus) -> bool {
    attention(status).primary().is_some() && !status.needs_elevation
}

/// Operation name of the host's skill install results.
pub const SKILL_REPORT: &str = "skill_report";

/// What a skill job did and how it ended (the `skill_report` result).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillReportResult {
    /// `false` for the dry run that probes, `true` to install.
    pub install: bool,
    pub result: Result<SkillReport, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillReport {
    pub skill: String,
    pub dry_run: bool,
    pub targets: Vec<SkillTarget>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillTarget {
    pub harness: String,
    pub path: String,
    pub outcome: String,
    pub detail: Option<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillState {
    Installed,
    NotInstalled,
    Outdated,
    Conflict,
    NoAgent,
    Unavailable,
}
impl SkillState {
    pub fn label(self) -> T {
        match self {
            Self::Installed => T::AgentSkillStateInstalled,
            Self::NotInstalled => T::AgentSkillStateNotInstalled,
            Self::Outdated => T::AgentSkillStateOutdated,
            Self::Conflict => T::AgentSkillStateConflict,
            Self::NoAgent => T::AgentSkillStateNoAgent,
            Self::Unavailable => T::AgentSkillStateUnavailable,
        }
    }
    /// Whether installing would change anything: a first install or an update.
    pub fn installable(self) -> bool {
        matches!(self, Self::NotInstalled | Self::Outdated)
    }
    pub fn primary(self) -> Option<T> {
        match self {
            Self::NotInstalled => Some(T::AgentSkillInstall),
            Self::Outdated => Some(T::AgentSkillUpdate),
            _ => None,
        }
    }
}
pub fn skill_state(report: Option<&SkillReport>) -> SkillState {
    let Some(report) = report.filter(|r| !r.targets.is_empty()) else {
        return SkillState::Unavailable;
    };
    if report.targets.iter().any(|t| t.outcome == "conflict") {
        return SkillState::Conflict;
    }
    if !report
        .targets
        .iter()
        .skip(1)
        .any(|t| t.outcome != "skipped")
    {
        return SkillState::NoAgent;
    }
    if report.targets[0].outcome == "installed" {
        return SkillState::NotInstalled;
    }
    if report
        .targets
        .iter()
        .all(|t| matches!(t.outcome.as_str(), "unchanged" | "skipped"))
    {
        return SkillState::Installed;
    }
    SkillState::Outdated
}

/// A host job's last result and the jobs of each kind (probe, mutation)
/// still running. The host answers a job with a native result that carries
/// no generation, so the state keeps the running job's generation itself and
/// resolves the job's waiters when its result lands.
pub struct NativeState<T> {
    pub value: Option<T>,
    pub loading: bool,
    pub busy: bool,
    pub error: Option<String>,
    sequence: u64,
    applied: u64,
    running: [Option<Running<T>>; 2],
}

struct Running<T> {
    generation: u64,
    waiter: futures::channel::oneshot::Sender<Option<T>>,
}

impl<T> Default for NativeState<T> {
    fn default() -> Self {
        Self::empty()
    }
}

impl<T> NativeState<T> {
    pub fn empty() -> Self {
        Self {
            value: None,
            loading: false,
            busy: false,
            error: None,
            sequence: 0,
            applied: 0,
            running: [None, None],
        }
    }
}

impl<T: Clone> NativeState<T> {
    /// Starts a job of one kind, or `None` while one of that kind runs. The
    /// receiver resolves with the job's value, `None` when it failed or the
    /// state went away.
    pub fn begin(
        &mut self,
        mutation: bool,
    ) -> Option<futures::channel::oneshot::Receiver<Option<T>>> {
        let slot = &mut self.running[usize::from(mutation)];
        if slot.is_some() {
            return None;
        }
        self.sequence += 1;
        let (waiter, receiver) = futures::channel::oneshot::channel();
        *slot = Some(Running {
            generation: self.sequence,
            waiter,
        });
        if mutation {
            self.busy = true;
            self.error = None;
        } else {
            self.loading = true;
        }
        Some(receiver)
    }

    /// Applies the result of the running job of this kind. A result older
    /// than the one shown only settles its job; a result no job asked for
    /// counts as the newest.
    pub fn complete(&mut self, result: Result<T, String>, mutation: bool) {
        let running = self.running[usize::from(mutation)].take();
        if mutation {
            self.busy = false;
        } else {
            self.loading = false;
        }
        let generation = running
            .as_ref()
            .map_or(self.sequence, |running| running.generation);
        if let Some(running) = running {
            let _ = running.waiter.send(result.as_ref().ok().cloned());
        }
        if generation < self.applied {
            return;
        }
        self.applied = generation;
        match result {
            Ok(value) => {
                self.value = Some(value);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
}

pub fn parse_skill_report(stdout: &[u8]) -> Result<SkillReport, String> {
    let value: serde_json::Value = serde_json::from_slice(stdout).map_err(|_| {
        format!(
            "unexpected output from chro skill install: {}",
            String::from_utf8_lossy(stdout).trim()
        )
    })?;
    if value["ok"] == true {
        return serde_json::from_value(value["result"].clone())
            .map_err(|_| "chro skill install failed".into());
    }
    Err(value["error"]["message"]
        .as_str()
        .unwrap_or("chro skill install failed")
        .to_string())
}

pub fn badge(
    update: bool,
    registration: Option<&CliInstallStatus>,
    skill: Option<&SkillReport>,
) -> bool {
    update
        || registration.is_some_and(|s| attention(s).needs_attention())
        || matches!(
            skill_state(skill),
            SkillState::Outdated | SkillState::Conflict
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registration(
        state: InstallState,
        supported: bool,
        path_configured: bool,
    ) -> CliInstallStatus {
        CliInstallStatus {
            platform: "darwin".into(),
            command_name: "chro".into(),
            command_path: None,
            path_directory: None,
            path_configured,
            needs_elevation: false,
            launcher_path: None,
            install_method: None,
            supported,
            state,
            current_target: None,
            detail: None,
        }
    }

    #[test]
    fn registration_actions_and_badge_table() {
        for (raw, path, expected, primary, remove, warning) in [
            (
                InstallState::Installed,
                true,
                Attention::Ready,
                None,
                true,
                false,
            ),
            (
                InstallState::Installed,
                false,
                Attention::NeedsPath,
                None,
                true,
                true,
            ),
            (
                InstallState::NotInstalled,
                false,
                Attention::NeedsInstall,
                Some(T::ChroCliInstall),
                false,
                true,
            ),
            (
                InstallState::Stale,
                true,
                Attention::NeedsRepair,
                Some(T::ChroCliRepair),
                true,
                true,
            ),
            (
                InstallState::Conflict,
                true,
                Attention::Blocked,
                None,
                false,
                true,
            ),
            (
                InstallState::Unsupported,
                false,
                Attention::Unsupported,
                None,
                false,
                false,
            ),
        ] {
            let status = registration(raw, true, path);
            assert_eq!(attention(&status), expected);
            assert_eq!(attention(&status).primary(), primary);
            assert_eq!(can_remove(&status), remove);
            assert_eq!(badge(false, Some(&status), None), warning);
            let unsupported = registration(raw, false, path);
            assert_eq!(attention(&unsupported), Attention::Unsupported);
            assert!(!can_remove(&unsupported));
            assert!(!badge(false, Some(&unsupported), None));
        }
        assert!(!badge(false, None, None));
        assert!(badge(true, None, None));
    }

    #[test]
    fn onboarding_registers_silently_only_when_there_is_work_and_no_prompt() {
        let registers = |state, supported, needs_elevation| {
            let mut status = registration(state, supported, true);
            status.needs_elevation = needs_elevation;
            registers_on_continue(&status)
        };
        assert!(registers(InstallState::NotInstalled, true, false));
        assert!(registers(InstallState::Stale, true, false));
        assert!(!registers(InstallState::NotInstalled, true, true));
        assert!(!registers(InstallState::Installed, true, false));
        assert!(!registers(InstallState::Conflict, true, false));
        assert!(!registers(InstallState::NotInstalled, false, false));
    }

    #[test]
    fn probes_and_mutations_have_independent_progress_and_ignore_older_results() {
        let mut state = NativeState::empty();
        let probe = state.begin(false).unwrap();
        let mutation = state.begin(true).unwrap();
        assert!(state.loading && state.busy);
        assert!(state.begin(true).is_none());
        state.complete(Ok(2), true);
        assert!(state.loading && !state.busy);
        state.complete(Ok(1), false);
        assert_eq!(state.value, Some(2));
        assert!(!state.loading);
        // Each job still learns its own outcome, even the one not shown.
        assert_eq!(futures::executor::block_on(mutation), Ok(Some(2)));
        assert_eq!(futures::executor::block_on(probe), Ok(Some(1)));
    }

    #[test]
    fn native_failures_retain_last_good_value() {
        let mut state = NativeState::empty();
        let _job = state.begin(false).unwrap();
        state.complete(Ok(42), false);
        let failed = state.begin(false).unwrap();
        state.complete(Err("probe failed".into()), false);
        assert_eq!(futures::executor::block_on(failed), Ok(None));
        assert_eq!(state.value, Some(42));
        assert_eq!(state.error.as_deref(), Some("probe failed"));
        assert!(!state.loading);
        let _job = state.begin(false).unwrap();
        state.complete(Ok(43), false);
        assert!(state.error.is_none());
    }

    #[test]
    fn an_unrequested_result_counts_as_the_newest() {
        let mut state = NativeState::empty();
        let _job = state.begin(false).unwrap();
        state.complete(Ok(1), false);
        state.complete(Ok(2), true);
        assert_eq!(state.value, Some(2));
        assert!(!state.busy);
    }

    #[test]
    fn skill_priority_table() {
        for (outcomes, expected) in [
            (vec![], SkillState::Unavailable),
            (vec!["installed", "skipped", "skipped"], SkillState::NoAgent),
            (vec!["conflict", "skipped"], SkillState::Conflict),
            (vec!["installed", "unchanged"], SkillState::NotInstalled),
            (
                vec!["unchanged", "unchanged", "skipped"],
                SkillState::Installed,
            ),
            (vec!["unchanged", "installed"], SkillState::Outdated),
            (vec!["updated", "unchanged"], SkillState::Outdated),
        ] {
            let report = SkillReport {
                skill: "test".into(),
                dry_run: true,
                targets: outcomes
                    .into_iter()
                    .map(|outcome| SkillTarget {
                        harness: String::new(),
                        path: String::new(),
                        outcome: outcome.into(),
                        detail: None,
                    })
                    .collect(),
            };
            assert_eq!(skill_state(Some(&report)), expected);
            assert_eq!(
                badge(false, None, Some(&report)),
                matches!(expected, SkillState::Outdated | SkillState::Conflict)
            );
        }
        assert_eq!(skill_state(None), SkillState::Unavailable);
    }

    #[test]
    fn parses_the_cli_envelope_and_preserves_errors() {
        assert!(parse_skill_report(
            br#"{"ok":true,"result":{"skill":"x","dry_run":true,"targets":[]},"meta":{}}"#
        )
        .is_ok());
        assert_eq!(
            parse_skill_report(br#"{"ok":false,"error":{"message":"no home directory"}}"#)
                .unwrap_err(),
            "no home directory"
        );
        assert_eq!(
            parse_skill_report(b"broken").unwrap_err(),
            "unexpected output from chro skill install: broken"
        );
        assert_eq!(
            parse_skill_report(b"{}").unwrap_err(),
            "chro skill install failed"
        );
    }
}
