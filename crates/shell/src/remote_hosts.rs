//! Remote hosts as the desktop shows them: the registry Settings › 接続
//! edits, the rows the location picker offers, the connection notice of a
//! turn running on a host, and the edit dialog's validation. Keys are sent
//! once and never held here after the request is built.

use std::collections::HashSet;

use backend_protocol::{BaseCodingAgent, ExecutionLocation, RunId};
use server_contract::{
    AddRemoteHost, RemoteHost, RemoteHostId, RemoteHostStatus, RemoteTurnConnection,
    UpdateRemoteHost,
};
use ui_core::i18n::{Locale, TranslationKey as T};

/// The beta key both the shell and the server read.
pub const BETA_KEY: &str = "remote_hosts";

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

/// The configured hosts, each with the status of its latest probe.
#[derive(Default)]
pub struct RemoteHostRegistry {
    /// `None` until the first list arrives.
    hosts: Option<Vec<RemoteHost>>,
    pub error: Option<String>,
    revision: u64,
    checking: HashSet<RemoteHostId>,
}

impl RemoteHostRegistry {
    pub fn loaded(&self) -> bool {
        self.hosts.is_some()
    }

    pub fn hosts(&self) -> &[RemoteHost] {
        self.hosts.as_deref().unwrap_or_default()
    }

    pub fn host(&self, id: RemoteHostId) -> Option<&RemoteHost> {
        self.hosts().iter().find(|host| host.id == id)
    }

    /// Starts a list request; an answer to an older one is ignored.
    pub fn begin_load(&mut self) -> u64 {
        self.revision += 1;
        self.revision
    }

    pub fn apply_list(&mut self, revision: u64, result: Result<Vec<RemoteHost>, String>) -> bool {
        if revision != self.revision {
            return false;
        }
        match result {
            Ok(hosts) => {
                self.hosts = Some(hosts);
                self.error = None;
            }
            // The last good list stays; the error says why it may be stale.
            Err(error) => self.error = Some(error),
        }
        true
    }

    /// Starts a probe of `id`; `false` while one is already under way.
    pub fn begin_check(&mut self, id: RemoteHostId) -> bool {
        self.checking.insert(id)
    }

    pub fn checking(&self, id: RemoteHostId) -> bool {
        self.checking.contains(&id)
    }

    pub fn apply_check(&mut self, id: RemoteHostId, result: Result<RemoteHostStatus, String>) {
        self.checking.remove(&id);
        let status = result.unwrap_or(RemoteHostStatus::Offline);
        if let Some(host) = self
            .hosts
            .as_mut()
            .and_then(|hosts| hosts.iter_mut().find(|host| host.id == id))
        {
            host.status = status;
        }
    }

    /// A host the server saved (added or changed) replaces its old record.
    pub fn apply_saved(&mut self, saved: RemoteHost) {
        // A newer list supersedes any request still in flight.
        self.revision += 1;
        let hosts = self.hosts.get_or_insert_with(Vec::new);
        match hosts.iter_mut().find(|host| host.id == saved.id) {
            Some(host) => *host = saved,
            None => hosts.push(saved),
        }
    }

    pub fn apply_removed(&mut self, id: RemoteHostId) {
        self.revision += 1;
        if let Some(hosts) = self.hosts.as_mut() {
            hosts.retain(|host| host.id != id);
        }
    }
}

// ---------------------------------------------------------------------------
// Location picker
// ---------------------------------------------------------------------------

/// What a picker row is called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocationLabel {
    Computer,
    Cloud,
    Host(String),
}

impl LocationLabel {
    pub fn text(&self, locale: Locale) -> String {
        match self {
            Self::Computer => locale.original_text(T::CloudLocationComputer).into(),
            Self::Cloud => locale.original_text(T::CloudLocationCloud).into(),
            Self::Host(name) => name.clone(),
        }
    }

    pub fn icon(&self) -> &'static str {
        match self {
            Self::Computer => "laptop",
            Self::Cloud => "cloud",
            Self::Host(_) => "server",
        }
    }
}

/// The muted note at a row's right edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocationNote {
    /// A host whose latest probe found it not ready: offline, refusing the
    /// key, or running a Hermes that needs an update.
    Unavailable(RemoteHostStatus),
    /// The tab's agent runs only on this computer (Cloud row).
    ComputerOnly(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocationOption {
    pub location: ExecutionLocation,
    pub label: LocationLabel,
    pub note: Option<LocationNote>,
    pub disabled: bool,
}

/// The rows of the new-session location picker: this computer, Cloud when it
/// is available, then every enabled host.
pub fn location_options(
    cloud_available: bool,
    local_only_agent: Option<&'static str>,
    hosts: &[RemoteHost],
) -> Vec<LocationOption> {
    let mut options = vec![LocationOption {
        location: ExecutionLocation::Computer,
        label: LocationLabel::Computer,
        note: None,
        disabled: false,
    }];
    if cloud_available {
        options.push(LocationOption {
            location: ExecutionLocation::Cloud,
            label: LocationLabel::Cloud,
            note: local_only_agent.map(LocationNote::ComputerOnly),
            disabled: local_only_agent.is_some(),
        });
    }
    options.extend(hosts.iter().filter(|host| host.enabled).map(|host| {
        LocationOption {
            location: ExecutionLocation::RemoteHost(host.id),
            label: LocationLabel::Host(host.name.clone()),
            note: (host.status != RemoteHostStatus::Connected)
                .then_some(LocationNote::Unavailable(host.status)),
            disabled: false,
        }
    }));
    options
}

/// The rows whose label contains `query` (case-insensitive).
pub fn filter_options(
    options: Vec<LocationOption>,
    query: &str,
    locale: Locale,
) -> Vec<LocationOption> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return options;
    }
    options
        .into_iter()
        .filter(|option| option.label.text(locale).to_lowercase().contains(&query))
        .collect()
}

/// What choosing a picker row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocationChoice {
    pub location: ExecutionLocation,
    /// Probe the host again: it was offline when chosen.
    pub recheck: Option<RemoteHostId>,
}

pub fn choose_location(option: &LocationOption) -> Option<LocationChoice> {
    if option.disabled {
        return None;
    }
    Some(LocationChoice {
        location: option.location,
        recheck: option
            .location
            .remote_host()
            .filter(|_| matches!(option.note, Some(LocationNote::Unavailable(_)))),
    })
}

/// A location that runs one agent only: a host runs its Hermes agent.
pub fn fixed_agent(location: ExecutionLocation) -> Option<BaseCodingAgent> {
    location.remote_host().map(|_| BaseCodingAgent::Hermes)
}

/// The branch and Worktree chips apply only where chro keeps the files.
pub fn shows_git_chips(location: ExecutionLocation) -> bool {
    location.remote_host().is_none()
}

/// The label of a location chip or header chip. A host missing from the
/// registry (removed, or not loaded yet) is named by its short id.
pub fn location_label(location: ExecutionLocation, registry: &RemoteHostRegistry) -> LocationLabel {
    match location {
        ExecutionLocation::Computer => LocationLabel::Computer,
        ExecutionLocation::Cloud => LocationLabel::Cloud,
        ExecutionLocation::RemoteHost(id) => LocationLabel::Host(
            registry
                .host(id)
                .map(|host| host.name.clone())
                .unwrap_or_else(|| id.to_string().chars().take(8).collect()),
        ),
    }
}

// ---------------------------------------------------------------------------
// Turn connection notice
// ---------------------------------------------------------------------------

/// A turn on a host that ended because the host stayed unreachable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconnectFailure {
    pub host: String,
    /// How long the host had not answered, as the server wrote it.
    pub waited: Option<Waited>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waited {
    Hours(u64),
    Minutes(u64),
    Seconds(u64),
}

const FAILURE_PREFIX: &str = "Cannot reconnect to ";
const FAILURE_WAIT: &str = ": it has not answered for ";

/// Reads the server's lease failure ("Cannot reconnect to <host>: it has
/// not answered for 3 h"). `None` for any other message.
pub fn reconnect_failure(message: &str) -> Option<ReconnectFailure> {
    let rest = message.trim().strip_prefix(FAILURE_PREFIX)?;
    let (host, waited) = match rest.rfind(FAILURE_WAIT) {
        Some(at) => (&rest[..at], parse_waited(&rest[at + FAILURE_WAIT.len()..])),
        None => (rest.split(": ").next().unwrap_or(rest), None),
    };
    let host = host.trim();
    (!host.is_empty()).then(|| ReconnectFailure {
        host: host.to_string(),
        waited,
    })
}

fn parse_waited(text: &str) -> Option<Waited> {
    let (count, unit) = text.trim().split_once(' ')?;
    let count = count.parse().ok()?;
    match unit.trim() {
        "h" => Some(Waited::Hours(count)),
        "min" => Some(Waited::Minutes(count)),
        "s" => Some(Waited::Seconds(count)),
        _ => None,
    }
}

fn waited_text(locale: Locale, waited: Waited) -> String {
    let (count, one, many) = match waited {
        Waited::Hours(count) => (
            count,
            T::RemoteHostDurationHourOne,
            T::RemoteHostDurationHours,
        ),
        Waited::Minutes(count) => (
            count,
            T::RemoteHostDurationMinuteOne,
            T::RemoteHostDurationMinutes,
        ),
        Waited::Seconds(count) => (
            count,
            T::RemoteHostDurationSecondOne,
            T::RemoteHostDurationSeconds,
        ),
    };
    if count == 1 {
        locale.original_text(one).into()
    } else {
        locale
            .original_text(many)
            .replace("{count}", &count.to_string())
    }
}

/// The localized failure line.
pub fn reconnect_failure_text(locale: Locale, failure: &ReconnectFailure) -> String {
    match failure.waited {
        Some(waited) => locale
            .original_text(T::RemoteHostReconnectFailed)
            .replace("{host}", &failure.host)
            .replace("{duration}", &waited_text(locale, waited)),
        None => locale
            .original_text(T::RemoteHostReconnectFailedShort)
            .replace("{host}", &failure.host),
    }
}

/// The localized text of a conversation error, when it is the lease failure.
pub fn localized_error(locale: Locale, message: &str) -> Option<String> {
    reconnect_failure(message).map(|failure| reconnect_failure_text(locale, &failure))
}

/// The newest turn of a session on a host, as the notice watches it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnPhase {
    Running(RunId),
    /// The newest turn ended; `failure` when it ended on the lease.
    Ended {
        run: RunId,
        failure: Option<ReconnectFailure>,
    },
    None,
}

/// What the composer notice shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnNoticeView {
    Hidden,
    Disconnected { reconnecting: bool },
    Failed(ReconnectFailure),
}

/// The connection of a session's turn on a host. While a turn runs the shell
/// asks the server for its connection; after the host's event stream drops
/// the notice offers 再接続 (poll now), and a turn that ended on the lease
/// offers 再試行 (a new turn).
#[derive(Default)]
pub struct RemoteTurnNotice {
    phase: Option<TurnPhase>,
    connected: bool,
    reconnecting: bool,
    /// The server took the reconnect: the next answer settles it.
    reconnect_delivered: bool,
    revision: u64,
    retried: Option<RunId>,
}

impl RemoteTurnNotice {
    /// Follows the session's newest turn. Returns the run to ask about and
    /// the revision to tag that request with when a new turn starts running.
    pub fn observe(&mut self, phase: TurnPhase) -> Option<(RunId, u64)> {
        if self.phase.as_ref() == Some(&phase) {
            return None;
        }
        self.phase = Some(phase.clone());
        self.revision += 1;
        self.reconnecting = false;
        self.reconnect_delivered = false;
        self.connected = true;
        match phase {
            TurnPhase::Running(run) => Some((run, self.revision)),
            TurnPhase::Ended { .. } | TurnPhase::None => None,
        }
    }

    /// The running turn to ask about again, with the revision to tag it.
    pub fn poll(&self) -> Option<(RunId, u64)> {
        match self.phase {
            Some(TurnPhase::Running(run)) => Some((run, self.revision)),
            _ => None,
        }
    }

    /// The server's answer. `Ok(None)`: the run is no longer a running turn
    /// on a host (it ended; the next observed phase says how).
    pub fn apply_connection(
        &mut self,
        revision: u64,
        result: Result<Option<RemoteTurnConnection>, String>,
    ) -> bool {
        if revision != self.revision {
            return false;
        }
        match result {
            Ok(Some(connection)) => {
                // A reconnect ends with the first answer after the server
                // polled the host: back, or still dropped (press again).
                if connection.connected || self.reconnect_delivered {
                    self.reconnecting = false;
                    self.reconnect_delivered = false;
                }
                self.connected = connection.connected;
            }
            Ok(None) => {
                self.connected = true;
                self.reconnecting = false;
                self.reconnect_delivered = false;
            }
            // Asking failed: keep what was known.
            Err(_) => {}
        }
        true
    }

    /// 再接続: the run to poll now and the revision to tag it with.
    pub fn reconnect(&mut self) -> Option<(RunId, u64)> {
        if self.connected || self.reconnecting {
            return None;
        }
        let (run, revision) = self.poll()?;
        self.reconnecting = true;
        self.reconnect_delivered = false;
        Some((run, revision))
    }

    /// The reconnect request was delivered (or not); the next connection
    /// answer says whether the turn is back.
    pub fn apply_reconnect(&mut self, revision: u64, result: Result<(), String>) {
        if revision != self.revision || !self.reconnecting {
            return;
        }
        match result {
            Ok(()) => self.reconnect_delivered = true,
            Err(_) => self.reconnecting = false,
        }
    }

    /// 再試行: the failed run, once; the shell starts a new turn for it.
    pub fn retry(&mut self) -> Option<RunId> {
        match &self.phase {
            Some(TurnPhase::Ended {
                run,
                failure: Some(_),
            }) if self.retried != Some(*run) => {
                self.retried = Some(*run);
                Some(*run)
            }
            _ => None,
        }
    }

    pub fn view(&self) -> TurnNoticeView {
        match &self.phase {
            Some(TurnPhase::Running(_)) if !self.connected => TurnNoticeView::Disconnected {
                reconnecting: self.reconnecting,
            },
            Some(TurnPhase::Ended {
                run,
                failure: Some(failure),
            }) if self.retried != Some(*run) => TurnNoticeView::Failed(failure.clone()),
            _ => TurnNoticeView::Hidden,
        }
    }
}

// ---------------------------------------------------------------------------
// Settings › 接続
// ---------------------------------------------------------------------------

/// The dot colour of a host row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusTone {
    Connected,
    Offline,
    /// The person has to act: a key or an update.
    Attention,
}

/// The words for a host that is not connected; `None` when it is.
pub fn status_text(locale: Locale, status: RemoteHostStatus) -> Option<&'static str> {
    let key = match status {
        RemoteHostStatus::Connected => return None,
        RemoteHostStatus::Offline => T::RemoteHostOffline,
        RemoteHostStatus::NeedsAuth => T::RemoteHostNeedsAuth,
        RemoteHostStatus::NeedsUpdate => T::RemoteHostNeedsUpdate,
    };
    Some(locale.original_text(key))
}

/// A host row's small status line: "● Hermes API" plus the state when the
/// host is not connected.
pub fn status_line(locale: Locale, host: &RemoteHost) -> (StatusTone, String) {
    let protocol = locale.original_text(T::RemoteHostProtocolHermesApi);
    let tone = match host.status {
        RemoteHostStatus::Connected => StatusTone::Connected,
        RemoteHostStatus::Offline => StatusTone::Offline,
        RemoteHostStatus::NeedsAuth | RemoteHostStatus::NeedsUpdate => StatusTone::Attention,
    };
    let line = match status_text(locale, host.status) {
        Some(state) => format!("{protocol} · {state}"),
        None => protocol.to_string(),
    };
    (tone, line)
}

/// The add/edit dialog's fields. The key field is write-only: an edited
/// host's key is never shown, and leaving it blank keeps it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct HostForm {
    pub editing: Option<RemoteHost>,
    pub name: String,
    pub address: String,
    pub key: String,
}

/// The key never reaches logs through a derived `Debug`.
impl std::fmt::Debug for HostForm {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HostForm")
            .field("editing", &self.editing.as_ref().map(|host| host.id))
            .field("name", &self.name)
            .field("address", &self.address)
            .field("key", &(!self.key.is_empty()).then_some("<redacted>"))
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormError {
    NameMissing,
    NameTaken,
    AddressInvalid,
    KeyMissing,
}

impl FormError {
    pub fn key(self) -> T {
        match self {
            Self::NameMissing => T::RemoteHostErrorName,
            Self::NameTaken => T::RemoteHostErrorNameTaken,
            Self::AddressInvalid => T::RemoteHostErrorAddress,
            Self::KeyMissing => T::RemoteHostErrorKey,
        }
    }
}

/// What saving the dialog sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormSubmission {
    Add(AddRemoteHost),
    Update(RemoteHostId, UpdateRemoteHost),
    /// Nothing changed: the dialog just closes.
    Unchanged,
}

impl HostForm {
    pub fn new_host() -> Self {
        Self::default()
    }

    pub fn edit(host: &RemoteHost) -> Self {
        Self {
            editing: Some(host.clone()),
            name: host.name.clone(),
            address: host.base_url.clone(),
            key: String::new(),
        }
    }

    pub fn validate(&self, others: &[RemoteHost]) -> Result<FormSubmission, Vec<FormError>> {
        let name = self.name.trim();
        let address = normalize_address(&self.address);
        let key = self.key.trim();
        let mut errors = Vec::new();
        if name.is_empty() {
            errors.push(FormError::NameMissing);
        } else if others.iter().any(|host| {
            Some(host.id) != self.editing.as_ref().map(|editing| editing.id)
                && host.name.trim().eq_ignore_ascii_case(name)
        }) {
            errors.push(FormError::NameTaken);
        }
        if address.is_none() {
            errors.push(FormError::AddressInvalid);
        }
        if self.editing.is_none() && key.is_empty() {
            errors.push(FormError::KeyMissing);
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let address = address.expect("validated above");
        Ok(match &self.editing {
            None => FormSubmission::Add(AddRemoteHost {
                name: name.into(),
                base_url: address,
                key: key.into(),
            }),
            Some(host) => {
                let update = UpdateRemoteHost {
                    name: (name != host.name).then(|| name.into()),
                    // The server keeps a trailing slash; compare like for like.
                    base_url: (normalize_address(&host.base_url).as_ref() != Some(&address))
                        .then_some(address),
                    key: (!key.is_empty()).then(|| key.into()),
                    enabled: None,
                };
                if update == UpdateRemoteHost::default() {
                    FormSubmission::Unchanged
                } else {
                    FormSubmission::Update(host.id, update)
                }
            }
        })
    }
}

/// An `http(s)://host[:port][/path]` address without a trailing slash.
fn normalize_address(address: &str) -> Option<String> {
    let url = url::Url::parse(address.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none_or(str::is_empty)
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    Some(url.as_str().trim_end_matches('/').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn host(n: u128, name: &str, status: RemoteHostStatus, enabled: bool) -> RemoteHost {
        RemoteHost {
            id: RemoteHostId::from_uuid(Uuid::from_u128(n)),
            name: name.into(),
            base_url: format!("http://100.64.0.{n}:8642"),
            protocol: Default::default(),
            enabled,
            status,
        }
    }

    fn run(n: u128) -> RunId {
        RunId::from_uuid(Uuid::from_u128(n))
    }

    fn labels(options: &[LocationOption]) -> Vec<(String, Option<LocationNote>, bool)> {
        options
            .iter()
            .map(|option| (option.label.text(Locale::Ja), option.note, option.disabled))
            .collect()
    }

    #[test]
    fn the_picker_offers_this_computer_and_cloud_when_there_are_no_hosts() {
        assert_eq!(
            labels(&location_options(true, None, &[])),
            [
                ("このコンピュータ".into(), None, false),
                ("クラウド".into(), None, false),
            ]
        );
        assert_eq!(
            labels(&location_options(false, None, &[])),
            [("このコンピュータ".into(), None, false)]
        );
    }

    #[test]
    fn the_picker_lists_enabled_hosts_and_marks_only_unreachable_ones() {
        let hosts = [
            host(1, "build-01", RemoteHostStatus::Connected, true),
            host(2, "staging-02", RemoteHostStatus::Offline, true),
            host(3, "ops-bot", RemoteHostStatus::NeedsAuth, true),
            host(4, "retired", RemoteHostStatus::Connected, false),
        ];
        let options = location_options(true, None, &hosts);
        assert_eq!(
            labels(&options),
            [
                ("このコンピュータ".into(), None, false),
                ("クラウド".into(), None, false),
                ("build-01".into(), None, false),
                (
                    "staging-02".into(),
                    Some(LocationNote::Unavailable(RemoteHostStatus::Offline)),
                    false
                ),
                (
                    "ops-bot".into(),
                    Some(LocationNote::Unavailable(RemoteHostStatus::NeedsAuth)),
                    false
                ),
            ]
        );
        assert_eq!(options[2].label.icon(), "server");
        assert_eq!(
            options[2].location,
            ExecutionLocation::RemoteHost(hosts[0].id)
        );
    }

    #[test]
    fn choosing_an_offline_host_probes_it_again_and_a_connected_one_does_not() {
        let hosts = [
            host(1, "build-01", RemoteHostStatus::Connected, true),
            host(2, "staging-02", RemoteHostStatus::Offline, true),
        ];
        let options = location_options(false, None, &hosts);
        assert_eq!(
            choose_location(&options[1]),
            Some(LocationChoice {
                location: ExecutionLocation::RemoteHost(hosts[0].id),
                recheck: None,
            })
        );
        assert_eq!(
            choose_location(&options[2]),
            Some(LocationChoice {
                location: ExecutionLocation::RemoteHost(hosts[1].id),
                recheck: Some(hosts[1].id),
            })
        );
    }

    #[test]
    fn cloud_is_refused_with_a_note_while_the_agent_runs_only_here() {
        let options = location_options(true, Some("Pi"), &[]);
        assert_eq!(options[1].note, Some(LocationNote::ComputerOnly("Pi")));
        assert!(options[1].disabled);
        assert_eq!(choose_location(&options[1]), None);
    }

    #[test]
    fn the_search_field_narrows_rows_by_their_shown_name() {
        let hosts = [
            host(1, "build-01", RemoteHostStatus::Connected, true),
            host(2, "staging-02", RemoteHostStatus::Offline, true),
        ];
        let options = filter_options(location_options(true, None, &hosts), "BUILD", Locale::En);
        assert_eq!(labels(&options).len(), 1);
        assert_eq!(options[0].label, LocationLabel::Host("build-01".into()));
        assert_eq!(
            filter_options(location_options(true, None, &hosts), "クラ", Locale::Ja).len(),
            1
        );
    }

    #[test]
    fn a_host_fixes_the_agent_to_hermes_and_hides_the_git_chips() {
        let id = RemoteHostId::from_uuid(Uuid::from_u128(1));
        assert_eq!(
            fixed_agent(ExecutionLocation::RemoteHost(id)),
            Some(BaseCodingAgent::Hermes)
        );
        assert!(!shows_git_chips(ExecutionLocation::RemoteHost(id)));
        for location in [ExecutionLocation::Computer, ExecutionLocation::Cloud] {
            assert_eq!(fixed_agent(location), None);
            assert!(shows_git_chips(location));
        }
    }

    #[test]
    fn the_header_chip_names_the_host_or_its_short_id_when_it_is_gone() {
        let mut registry = RemoteHostRegistry::default();
        let revision = registry.begin_load();
        let build = host(1, "build-01", RemoteHostStatus::Connected, true);
        registry.apply_list(revision, Ok(vec![build.clone()]));
        assert_eq!(
            location_label(ExecutionLocation::RemoteHost(build.id), &registry),
            LocationLabel::Host("build-01".into())
        );
        registry.apply_removed(build.id);
        assert_eq!(
            location_label(ExecutionLocation::RemoteHost(build.id), &registry),
            LocationLabel::Host("00000000".into())
        );
        assert_eq!(
            location_label(ExecutionLocation::Cloud, &registry),
            LocationLabel::Cloud
        );
    }

    #[test]
    fn the_registry_ignores_stale_lists_and_keeps_the_last_good_one_on_error() {
        let mut registry = RemoteHostRegistry::default();
        assert!(!registry.loaded());
        let first = registry.begin_load();
        let second = registry.begin_load();
        assert!(!registry.apply_list(first, Ok(vec![])));
        let build = host(1, "build-01", RemoteHostStatus::Connected, true);
        assert!(registry.apply_list(second, Ok(vec![build.clone()])));
        let third = registry.begin_load();
        registry.apply_list(third, Err("offline".into()));
        assert_eq!(registry.hosts(), std::slice::from_ref(&build));
        assert_eq!(registry.error.as_deref(), Some("offline"));
        assert!(registry.begin_check(build.id));
        assert!(!registry.begin_check(build.id));
        assert!(registry.checking(build.id));
        registry.apply_check(build.id, Err("timeout".into()));
        assert!(!registry.checking(build.id));
        assert_eq!(registry.hosts()[0].status, RemoteHostStatus::Offline);
        registry.apply_saved(RemoteHost {
            name: "build-1".into(),
            ..build.clone()
        });
        assert_eq!(registry.hosts().len(), 1);
        assert_eq!(registry.hosts()[0].name, "build-1");
    }

    // --- turn notice -------------------------------------------------------

    fn connection(connected: bool) -> Result<Option<RemoteTurnConnection>, String> {
        Ok(Some(RemoteTurnConnection {
            connected,
            disconnected_since: (!connected).then(chrono::Utc::now),
        }))
    }

    #[test]
    fn a_dropped_turn_offers_reconnect_and_hides_once_the_turn_answers() {
        let mut notice = RemoteTurnNotice::default();
        let (polled, revision) = notice.observe(TurnPhase::Running(run(1))).unwrap();
        assert_eq!(polled, run(1));
        notice.apply_connection(revision, connection(true));
        assert_eq!(notice.view(), TurnNoticeView::Hidden);

        notice.apply_connection(revision, connection(false));
        assert_eq!(
            notice.view(),
            TurnNoticeView::Disconnected {
                reconnecting: false
            }
        );
        let (reconnect_run, reconnect_revision) = notice.reconnect().unwrap();
        assert_eq!(reconnect_run, run(1));
        assert!(notice.reconnect().is_none(), "one reconnect at a time");
        assert_eq!(
            notice.view(),
            TurnNoticeView::Disconnected { reconnecting: true }
        );
        // A periodic answer that raced the reconnect request does not settle it.
        notice.apply_connection(revision, connection(false));
        assert_eq!(
            notice.view(),
            TurnNoticeView::Disconnected { reconnecting: true }
        );
        notice.apply_reconnect(reconnect_revision, Ok(()));
        // The host still did not answer the poll: the button comes back.
        notice.apply_connection(revision, connection(false));
        assert_eq!(
            notice.view(),
            TurnNoticeView::Disconnected {
                reconnecting: false
            }
        );
        notice.reconnect().unwrap();
        notice.apply_reconnect(reconnect_revision, Ok(()));
        // The host answered with the turn's end: the turn is no longer running.
        notice.apply_connection(revision, Ok(None));
        assert_eq!(notice.view(), TurnNoticeView::Hidden);
        assert!(notice
            .observe(TurnPhase::Ended {
                run: run(1),
                failure: None
            })
            .is_none());
        assert_eq!(notice.view(), TurnNoticeView::Hidden);
    }

    #[test]
    fn a_reconnected_stream_hides_the_notice() {
        let mut notice = RemoteTurnNotice::default();
        let (_, revision) = notice.observe(TurnPhase::Running(run(1))).unwrap();
        notice.apply_connection(revision, connection(false));
        notice.reconnect().unwrap();
        notice.apply_connection(revision, connection(true));
        assert_eq!(notice.view(), TurnNoticeView::Hidden);
    }

    #[test]
    fn a_failed_reconnect_request_lets_the_person_press_it_again() {
        let mut notice = RemoteTurnNotice::default();
        let (_, revision) = notice.observe(TurnPhase::Running(run(1))).unwrap();
        notice.apply_connection(revision, connection(false));
        let (_, reconnect) = notice.reconnect().unwrap();
        notice.apply_reconnect(reconnect, Err("offline".into()));
        assert_eq!(
            notice.view(),
            TurnNoticeView::Disconnected {
                reconnecting: false
            }
        );
        assert!(notice.reconnect().is_some());
    }

    #[test]
    fn a_turn_that_ends_on_the_lease_replaces_the_line_and_offers_retry_once() {
        let mut notice = RemoteTurnNotice::default();
        let (_, revision) = notice.observe(TurnPhase::Running(run(1))).unwrap();
        notice.apply_connection(revision, connection(false));
        let failure =
            reconnect_failure("Cannot reconnect to build-01: it has not answered for 3 h").unwrap();
        notice.observe(TurnPhase::Ended {
            run: run(1),
            failure: Some(failure.clone()),
        });
        // A late answer for the running turn changes nothing.
        assert!(!notice.apply_connection(revision, connection(false)));
        assert_eq!(notice.view(), TurnNoticeView::Failed(failure));
        assert!(notice.reconnect().is_none());
        assert_eq!(notice.retry(), Some(run(1)));
        assert_eq!(notice.retry(), None);
        assert_eq!(notice.view(), TurnNoticeView::Hidden);
        // The retried turn runs and is watched like any other.
        assert!(notice.observe(TurnPhase::Running(run(2))).is_some());
        assert_eq!(notice.view(), TurnNoticeView::Hidden);
    }

    #[test]
    fn other_failures_show_no_notice() {
        let mut notice = RemoteTurnNotice::default();
        notice.observe(TurnPhase::Ended {
            run: run(1),
            failure: None,
        });
        assert_eq!(notice.view(), TurnNoticeView::Hidden);
        assert_eq!(notice.retry(), None);
    }

    #[test]
    fn the_lease_failure_is_localized_in_both_languages() {
        let failure =
            reconnect_failure("Cannot reconnect to build-01: it has not answered for 3 h").unwrap();
        assert_eq!(
            failure,
            ReconnectFailure {
                host: "build-01".into(),
                waited: Some(Waited::Hours(3)),
            }
        );
        assert_eq!(
            reconnect_failure_text(Locale::Ja, &failure),
            "build-01 に再接続できません。3 時間応答がないため、この実行は失敗になりました。"
        );
        assert_eq!(
            reconnect_failure_text(Locale::En, &failure),
            "Can't reconnect to build-01. It did not answer for 3 hours, so this run failed."
        );
        assert_eq!(
            localized_error(
                Locale::En,
                "Cannot reconnect to ops:box: it has not answered for 1 min"
            )
            .as_deref(),
            Some("Can't reconnect to ops:box. It did not answer for 1 minute, so this run failed.")
        );
        assert_eq!(
            localized_error(Locale::Ja, "Cannot reconnect to x: refused").as_deref(),
            Some("x に再接続できません。")
        );
        assert_eq!(localized_error(Locale::En, "Some other failure"), None);
    }

    #[test]
    fn disconnect_copy_matches_the_mock() {
        assert_eq!(
            Locale::Ja
                .original_text(T::RemoteHostDisconnected)
                .replace("{host}", "build-01"),
            "build-01 との接続が切れました。このホスト上のセッションは保持されています。"
        );
        assert_eq!(
            Locale::En
                .original_text(T::RemoteHostDisconnected)
                .replace("{host}", "build-01"),
            "Connection to build-01 was lost. Your sessions on this host are kept."
        );
        assert_eq!(Locale::Ja.original_text(T::RemoteHostReconnect), "再接続");
        assert_eq!(Locale::Ja.original_text(T::RemoteHostRetry), "再試行");
    }

    // --- settings ------------------------------------------------------------

    #[test]
    fn host_rows_show_the_protocol_and_only_a_problem() {
        let rows = [
            host(1, "build-01", RemoteHostStatus::Connected, true),
            host(2, "staging-02", RemoteHostStatus::Offline, true),
            host(3, "ops-bot", RemoteHostStatus::NeedsAuth, true),
            host(4, "old-box", RemoteHostStatus::NeedsUpdate, true),
        ]
        .iter()
        .map(|host| status_line(Locale::Ja, host))
        .collect::<Vec<_>>();
        assert_eq!(
            rows,
            [
                (StatusTone::Connected, "Hermes API".to_string()),
                (StatusTone::Offline, "Hermes API · オフライン".to_string()),
                (StatusTone::Attention, "Hermes API · 認証が必要".to_string()),
                (StatusTone::Attention, "Hermes API · 更新が必要".to_string()),
            ]
        );
        assert_eq!(
            status_line(Locale::En, &host(3, "x", RemoteHostStatus::NeedsAuth, true)).1,
            "Hermes API · Needs authentication"
        );
    }

    #[test]
    fn adding_needs_a_name_an_http_address_and_a_key() {
        let form = HostForm::new_host();
        assert_eq!(
            form.validate(&[]),
            Err(vec![
                FormError::NameMissing,
                FormError::AddressInvalid,
                FormError::KeyMissing
            ])
        );
        for bad in ["100.64.0.2:8642", "ftp://box", "http://", "http://box/?a=1"] {
            let form = HostForm {
                name: "box".into(),
                address: bad.into(),
                key: "k".into(),
                ..HostForm::default()
            };
            assert_eq!(
                form.validate(&[]),
                Err(vec![FormError::AddressInvalid]),
                "{bad}"
            );
        }
        let form = HostForm {
            name: "  build-01 ".into(),
            address: " http://100.64.0.2:8642/ ".into(),
            key: " sk-test ".into(),
            ..HostForm::default()
        };
        assert_eq!(
            form.validate(&[]),
            Ok(FormSubmission::Add(AddRemoteHost {
                name: "build-01".into(),
                base_url: "http://100.64.0.2:8642".into(),
                key: "sk-test".into(),
            }))
        );
    }

    #[test]
    fn names_are_unique_among_the_other_hosts() {
        let existing = host(1, "build-01", RemoteHostStatus::Connected, true);
        let form = HostForm {
            name: "BUILD-01".into(),
            address: "https://box.example".into(),
            key: "k".into(),
            ..HostForm::default()
        };
        assert_eq!(
            form.validate(std::slice::from_ref(&existing)),
            Err(vec![FormError::NameTaken])
        );
        // Editing a host keeps its own name, and the address the server
        // stored with a trailing slash is not a change.
        let existing = RemoteHost {
            base_url: "http://100.64.0.1:8642/".into(),
            ..existing
        };
        let edit = HostForm::edit(&existing);
        assert_eq!(
            edit.validate(std::slice::from_ref(&existing)),
            Ok(FormSubmission::Unchanged)
        );
    }

    #[test]
    fn editing_never_shows_the_key_and_sends_only_what_changed() {
        let existing = host(1, "build-01", RemoteHostStatus::Connected, true);
        let mut form = HostForm::edit(&existing);
        assert_eq!(form.key, "");
        assert_eq!(form.address, "http://100.64.0.1:8642");
        form.address = "http://100.64.0.9:8642".into();
        assert_eq!(
            form.validate(std::slice::from_ref(&existing)),
            Ok(FormSubmission::Update(
                existing.id,
                UpdateRemoteHost {
                    base_url: Some("http://100.64.0.9:8642".into()),
                    ..UpdateRemoteHost::default()
                }
            ))
        );
        form.key = "sk-new".into();
        let Ok(FormSubmission::Update(_, update)) = form.validate(std::slice::from_ref(&existing))
        else {
            panic!("update");
        };
        assert_eq!(update.key.as_deref(), Some("sk-new"));
        assert!(!format!("{form:?}").contains("sk-new"));
    }
}
