//! Remote hosts as the desktop shows them: the registry Settings › Cloud・接続先
//! edits, the rows the location picker offers, the connection notice of a
//! turn running on a host, and the edit dialog's validation. Keys are sent
//! once and never held here after the request is built.
//!
//! A host speaks one of two protocols: SSH (chro logs in and runs Codex or
//! Claude Code there) or the Hermes agent's HTTP API. Either way a session on
//! a host carries the Hermes executor profile on the wire; an SSH host's own
//! agent setting decides which CLI runs.

use std::collections::HashSet;

use backend_protocol::{BaseCodingAgent, ExecutionLocation, RunId};
use server_contract::{
    AddRemoteHost, AddRemoteHostRequest, RemoteHostDetails, RemoteHostId, RemoteHostProbe,
    RemoteHostProtocol, RemoteHostStatus, RemoteTurnConnection, SshAgent, SshOptions,
    UpdateRemoteHost, UpdateRemoteHostRequest,
};
use ui_core::i18n::{Locale, TranslationKey as T};

/// Copy that has no translation key yet, chosen by the window's language.
fn localized(locale: Locale, ja: &'static str, en: &'static str) -> &'static str {
    if locale == Locale::Ja {
        ja
    } else {
        en
    }
}

/// The beta key both the shell and the server read.
pub const BETA_KEY: &str = "remote_hosts";

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

/// The configured hosts, each with the status of its latest probe and, for an
/// SSH host, its options and the environment that probe found.
#[derive(Default)]
pub struct RemoteHostRegistry {
    /// `None` until the first list arrives.
    hosts: Option<Vec<RemoteHostDetails>>,
    pub error: Option<String>,
    revision: u64,
    checking: HashSet<RemoteHostId>,
}

impl RemoteHostRegistry {
    pub fn loaded(&self) -> bool {
        self.hosts.is_some()
    }

    pub fn hosts(&self) -> &[RemoteHostDetails] {
        self.hosts.as_deref().unwrap_or_default()
    }

    pub fn host(&self, id: RemoteHostId) -> Option<&RemoteHostDetails> {
        self.hosts().iter().find(|details| details.host.id == id)
    }

    /// Starts a list request; an answer to an older one is ignored.
    pub fn begin_load(&mut self) -> u64 {
        self.revision += 1;
        self.revision
    }

    pub fn apply_list(
        &mut self,
        revision: u64,
        result: Result<Vec<RemoteHostDetails>, String>,
    ) -> bool {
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

    /// A probe's answer replaces the host's status and what it found. A
    /// probe that could not be asked reads as offline.
    pub fn apply_check(&mut self, id: RemoteHostId, result: Result<RemoteHostProbe, String>) {
        self.checking.remove(&id);
        // A list requested before this result may still carry the old status.
        self.revision += 1;
        let probe = result.unwrap_or(RemoteHostProbe {
            status: RemoteHostStatus::Offline,
            environment: None,
        });
        if let Some(details) = self
            .hosts
            .as_mut()
            .and_then(|hosts| hosts.iter_mut().find(|details| details.host.id == id))
        {
            details.host.status = probe.status;
            details.environment = probe.environment;
        }
    }

    /// A host the server saved (added or changed) replaces its old record.
    pub fn apply_saved(&mut self, saved: RemoteHostDetails) {
        // A newer list supersedes any request still in flight.
        self.revision += 1;
        let hosts = self.hosts.get_or_insert_with(Vec::new);
        match hosts
            .iter_mut()
            .find(|details| details.host.id == saved.host.id)
        {
            Some(details) => *details = saved,
            None => hosts.push(saved),
        }
    }

    pub fn apply_removed(&mut self, id: RemoteHostId) {
        self.revision += 1;
        if let Some(hosts) = self.hosts.as_mut() {
            hosts.retain(|details| details.host.id != id);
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

/// Only rows that cannot be selected need an explanation or an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocationNote {
    Unavailable,
    ComputerOnly(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocationOption {
    pub location: ExecutionLocation,
    pub label: LocationLabel,
    pub note: Option<LocationNote>,
    /// Also used to validate the submission target after a host goes offline.
    pub disabled: bool,
}

impl LocationOption {
    fn new(location: ExecutionLocation, label: LocationLabel, note: Option<LocationNote>) -> Self {
        Self {
            location,
            label,
            note,
            disabled: note.is_some(),
        }
    }

    pub fn tooltip(&self, locale: Locale) -> Option<String> {
        let LocationNote::ComputerOnly(agent) = self.note? else {
            return None;
        };
        Some(
            locale
                .original_text(T::CloudLocalOnlyTooltip)
                .replace("{agent}", agent),
        )
    }
}

/// The short protocol name rows and badges show.
pub fn protocol_label(protocol: RemoteHostProtocol) -> &'static str {
    match protocol {
        RemoteHostProtocol::Ssh => "SSH",
        RemoteHostProtocol::HermesApi => "Hermes",
    }
}

/// The agent an SSH host runs; `None` for a Hermes API host.
pub fn host_agent(details: &RemoteHostDetails) -> Option<SshAgent> {
    (details.host.protocol == RemoteHostProtocol::Ssh).then(|| {
        details
            .ssh
            .as_ref()
            .map(|ssh| ssh.agent)
            .unwrap_or_default()
    })
}

pub fn agent_label(agent: SshAgent) -> &'static str {
    match agent {
        SshAgent::Codex => "Codex",
        SshAgent::Claude => "Claude Code",
    }
}

/// The executor whose name and logo stand for an SSH host's agent.
pub fn agent_executor(agent: SshAgent) -> BaseCodingAgent {
    match agent {
        SshAgent::Codex => BaseCodingAgent::Codex,
        SshAgent::Claude => BaseCodingAgent::ClaudeCode,
    }
}

/// The rows of the new-session location picker: this computer, Cloud when it
/// is available, then every enabled host.
pub fn location_options(
    cloud_available: bool,
    local_only_agent: Option<&'static str>,
    hosts: &[RemoteHostDetails],
) -> Vec<LocationOption> {
    let mut options = vec![LocationOption::new(
        ExecutionLocation::Computer,
        LocationLabel::Computer,
        None,
    )];
    if cloud_available {
        options.push(LocationOption::new(
            ExecutionLocation::Cloud,
            LocationLabel::Cloud,
            local_only_agent.map(LocationNote::ComputerOnly),
        ));
    }
    options.extend(
        hosts
            .iter()
            .filter(|details| details.host.enabled)
            .map(|details| {
                let host = &details.host;
                LocationOption::new(
                    ExecutionLocation::RemoteHost(host.id),
                    LocationLabel::Host(host.name.clone()),
                    (host.status != RemoteHostStatus::Connected)
                        .then_some(LocationNote::Unavailable),
                )
            }),
    );
    options
}

/// The rows whose shown name contains `query` (case-insensitive).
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
pub enum LocationChoice {
    Select(ExecutionLocation),
    Check(RemoteHostId),
}

pub fn choose_location(option: &LocationOption) -> Option<LocationChoice> {
    match option.note {
        None => Some(LocationChoice::Select(option.location)),
        Some(LocationNote::Unavailable) => option.location.remote_host().map(LocationChoice::Check),
        Some(LocationNote::ComputerOnly(_)) => None,
    }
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
                .map(|details| details.host.name.clone())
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
// Settings › Cloud・接続先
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

/// What a host's status reads as, connected included.
pub fn state_text(locale: Locale, status: RemoteHostStatus) -> &'static str {
    status_text(locale, status).unwrap_or_else(|| locale.original_text(T::RemoteHostConnected))
}

/// The address a person typed or reads: an SSH destination without its
/// `ssh://` scheme, a Hermes URL as stored.
pub fn display_address(protocol: RemoteHostProtocol, base_url: &str) -> String {
    match protocol {
        RemoteHostProtocol::Ssh => base_url
            .strip_prefix("ssh://")
            .unwrap_or(base_url)
            .to_string(),
        RemoteHostProtocol::HermesApi => base_url.to_string(),
    }
}

/// A host row's small status line: the state, where the host is, what its
/// latest SSH probe found and the agent it runs, e.g.
/// "接続済み · spark · macOS arm64 · Codex".
pub fn host_summary(locale: Locale, details: &RemoteHostDetails) -> (StatusTone, String) {
    let host = &details.host;
    let tone = match host.status {
        RemoteHostStatus::Connected => StatusTone::Connected,
        RemoteHostStatus::Offline => StatusTone::Offline,
        RemoteHostStatus::NeedsAuth | RemoteHostStatus::NeedsUpdate => StatusTone::Attention,
    };
    let mut parts = vec![
        state_text(locale, host.status).to_string(),
        display_address(host.protocol, &host.base_url),
    ];
    if let Some(environment) = details
        .environment
        .as_ref()
        .filter(|_| host.status == RemoteHostStatus::Connected)
    {
        let os = match environment.os.as_str() {
            "Darwin" => "macOS",
            os => os,
        };
        parts.push(format!("{os} {}", environment.arch));
    }
    if let Some(agent) = host_agent(details) {
        parts.push(agent_label(agent).to_string());
    }
    (tone, parts.join(" · "))
}

/// Successful SSH probes enforce host key checking and enter the working
/// directory. They report tool availability, not versions or write access.
pub fn probe_details(locale: Locale, details: &RemoteHostDetails) -> Vec<String> {
    let host = &details.host;
    let status = state_text(locale, host.status);
    if host.protocol != RemoteHostProtocol::Ssh {
        return vec![format!("{} · {status}", protocol_label(host.protocol))];
    }
    let mut lines = vec![format!(
        "{} · {status}",
        locale.original_text(T::RemoteHostSshConnection)
    )];
    if host.status != RemoteHostStatus::Connected {
        return lines;
    }
    let Some(env) = &details.environment else {
        return lines;
    };
    lines.push(locale.original_text(T::RemoteHostKnownHosts).into());
    let tools = [
        ("git", env.git),
        ("claude", env.claude),
        ("codex", env.codex),
        ("python3", env.python3),
    ]
    .into_iter()
    .filter_map(|(tool, found)| found.then_some(tool))
    .collect::<Vec<_>>();
    let tools = if tools.is_empty() {
        locale.original_text(T::RemoteHostNoTools).to_owned()
    } else {
        tools.join(" · ")
    };
    lines.push(format!(
        "{} · {tools}",
        locale.original_text(T::RemoteHostTools)
    ));
    let directory = details
        .ssh
        .as_ref()
        .and_then(|ssh| ssh.remote_dir.as_deref())
        .unwrap_or("~");
    lines.push(format!(
        "{} · {directory}",
        locale.original_text(T::RemoteHostDirectory)
    ));
    lines
}

/// The add/edit dialog's fields. The key field is write-only: an edited
/// host's key is never shown, and leaving it blank keeps it. The SSH fields
/// apply only to an SSH host, the key only to a Hermes API host.
#[derive(Clone)]
pub struct HostForm {
    pub editing: Option<RemoteHostDetails>,
    pub protocol: RemoteHostProtocol,
    pub name: String,
    pub address: String,
    pub key: String,
    pub remote_dir: String,
    pub identity_file: String,
    pub agent: SshAgent,
}

/// The key never reaches logs through a derived `Debug`.
impl std::fmt::Debug for HostForm {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HostForm")
            .field(
                "editing",
                &self.editing.as_ref().map(|details| details.host.id),
            )
            .field("protocol", &self.protocol)
            .field("name", &self.name)
            .field("address", &self.address)
            .field("key", &(!self.key.is_empty()).then_some("<redacted>"))
            .field("remote_dir", &self.remote_dir)
            .field("identity_file", &self.identity_file)
            .field("agent", &self.agent)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormError {
    NameMissing,
    NameTaken,
    AddressInvalid,
    SshAddressInvalid,
    PathInvalid,
    KeyMissing,
}

impl FormError {
    pub fn text(self, locale: Locale) -> String {
        let key = match self {
            Self::NameMissing => T::RemoteHostErrorName,
            Self::NameTaken => T::RemoteHostErrorNameTaken,
            Self::AddressInvalid => T::RemoteHostErrorAddress,
            Self::KeyMissing => T::RemoteHostErrorKey,
            Self::SshAddressInvalid => {
                return localized(
                    locale,
                    "接続先には SSH のエイリアスまたは user@host[:port] を入力してください。",
                    "Enter an SSH alias or user@host[:port] as the destination.",
                )
                .into()
            }
            Self::PathInvalid => {
                return localized(
                    locale,
                    "作業ディレクトリと鍵ファイルのパスは、それぞれ 1 行で入力してください。",
                    "Enter the working directory and key file as one-line paths.",
                )
                .into()
            }
        };
        locale.original_text(key).into()
    }
}

/// What saving the dialog sends.
#[derive(Clone, Debug)]
pub enum FormSubmission {
    Add(AddRemoteHostRequest),
    Update(RemoteHostId, UpdateRemoteHostRequest),
    /// Nothing changed: the dialog just closes.
    Unchanged,
}

impl HostForm {
    /// A new host: SSH unless the person switches to the Hermes API.
    pub fn new_host() -> Self {
        Self {
            editing: None,
            protocol: RemoteHostProtocol::Ssh,
            name: String::new(),
            address: String::new(),
            key: String::new(),
            remote_dir: String::new(),
            identity_file: String::new(),
            agent: SshAgent::default(),
        }
    }

    pub fn edit(details: &RemoteHostDetails) -> Self {
        let host = &details.host;
        let ssh = details.ssh.clone().unwrap_or_default();
        Self {
            editing: Some(details.clone()),
            protocol: host.protocol,
            name: host.name.clone(),
            address: display_address(host.protocol, &host.base_url),
            key: String::new(),
            remote_dir: ssh.remote_dir.unwrap_or_default(),
            identity_file: ssh.identity_file.unwrap_or_default(),
            agent: ssh.agent,
        }
    }

    /// Fills the name and destination from a `~/.ssh/config` alias. A name
    /// the person typed is kept.
    pub fn use_candidate(&mut self, alias: &str) {
        let auto_named = self.name.trim().is_empty() || self.name.trim() == self.address.trim();
        if auto_named {
            self.name = alias.to_string();
        }
        self.address = alias.to_string();
    }

    pub fn validate(&self, others: &[RemoteHostDetails]) -> Result<FormSubmission, Vec<FormError>> {
        let name = self.name.trim();
        let key = self.key.trim();
        let ssh = self.protocol == RemoteHostProtocol::Ssh;
        let editing = self.editing.as_ref().map(|details| &details.host);
        let mut errors = Vec::new();
        if name.is_empty() {
            errors.push(FormError::NameMissing);
        } else if others.iter().any(|details| {
            Some(details.host.id) != editing.map(|host| host.id)
                && details.host.name.trim().eq_ignore_ascii_case(name)
        }) {
            errors.push(FormError::NameTaken);
        }
        let address = if ssh {
            ssh_destination(&self.address)
        } else {
            normalize_address(&self.address)
        };
        if address.is_none() {
            errors.push(if ssh {
                FormError::SshAddressInvalid
            } else {
                FormError::AddressInvalid
            });
        }
        let remote_dir = self.remote_dir.trim();
        let identity_file = self.identity_file.trim();
        if ssh
            && [remote_dir, identity_file]
                .iter()
                .any(|path| path.contains(char::is_control))
        {
            errors.push(FormError::PathInvalid);
        }
        if !ssh && editing.is_none() && key.is_empty() {
            errors.push(FormError::KeyMissing);
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let address = address.expect("validated above");
        let optional = |path: &str| (!path.is_empty()).then(|| path.to_string());
        let Some(details) = self.editing.as_ref() else {
            return Ok(FormSubmission::Add(AddRemoteHostRequest {
                host: AddRemoteHost {
                    name: name.into(),
                    base_url: address,
                    key: if ssh { String::new() } else { key.into() },
                },
                protocol: self.protocol,
                ssh: if ssh {
                    SshOptions {
                        agent: self.agent,
                        remote_dir: optional(remote_dir),
                        identity_file: optional(identity_file),
                    }
                } else {
                    SshOptions::default()
                },
            }));
        };
        let host = &details.host;
        let stored_address = if ssh {
            ssh_destination(&host.base_url)
        } else {
            // The server keeps a trailing slash; compare like for like.
            normalize_address(&host.base_url)
        };
        let stored = details.ssh.clone().unwrap_or_default();
        // An emptied path is sent as "" so the server resets it.
        let changed_path = |now: &str, before: Option<&String>| {
            (now != before.map(String::as_str).unwrap_or_default()).then(|| now.to_string())
        };
        let request = UpdateRemoteHostRequest {
            host: UpdateRemoteHost {
                name: (name != host.name).then(|| name.into()),
                base_url: (stored_address.as_ref() != Some(&address)).then_some(address),
                key: (!ssh && !key.is_empty()).then(|| key.into()),
                enabled: None,
            },
            protocol: None,
            agent: (ssh && self.agent != stored.agent).then_some(self.agent),
            remote_dir: ssh
                .then(|| changed_path(remote_dir, stored.remote_dir.as_ref()))
                .flatten(),
            identity_file: ssh
                .then(|| changed_path(identity_file, stored.identity_file.as_ref()))
                .flatten(),
        };
        let unchanged = request.host == UpdateRemoteHost::default()
            && request.agent.is_none()
            && request.remote_dir.is_none()
            && request.identity_file.is_none();
        Ok(if unchanged {
            FormSubmission::Unchanged
        } else {
            FormSubmission::Update(host.id, request)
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

/// A word OpenSSH can only read as a name, never as an option.
fn ssh_word(word: &str) -> bool {
    !word.is_empty()
        && !word.starts_with('-')
        && word
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

/// The stored form of an SSH destination: an OpenSSH alias as typed, or
/// `user@host[:port]` (with or without `ssh://`) as `ssh://user@host[:port]`.
/// The server applies the same rules again before it connects.
pub fn ssh_destination(address: &str) -> Option<String> {
    let address = address.trim();
    let authority = address.strip_prefix("ssh://").unwrap_or(address);
    if authority == address && ssh_word(address) {
        return Some(address.to_string());
    }
    let (user, rest) = match authority.split_once('@') {
        Some((user, rest)) if ssh_word(user) => (Some(user), rest),
        Some(_) => return None,
        None => (None, authority),
    };
    let (host, port) = if let Some(v6) = rest.strip_prefix('[') {
        let (ip, port) = v6.split_once(']')?;
        ip.parse::<std::net::Ipv6Addr>().ok()?;
        (rest[..ip.len() + 2].to_string(), port)
    } else {
        let at = rest.find(':').unwrap_or(rest.len());
        let (host, port) = rest.split_at(at);
        if !ssh_word(host) {
            return None;
        }
        (host.to_string(), port)
    };
    if !port.is_empty() {
        port.strip_prefix(':')?
            .parse::<u16>()
            .ok()
            .filter(|port| *port > 0)?;
    }
    let user = user.map(|user| format!("{user}@")).unwrap_or_default();
    Some(format!("ssh://{user}{host}{port}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use server_contract::{RemoteHost, SshEnvironment};
    use uuid::Uuid;

    fn host(n: u128, name: &str, status: RemoteHostStatus, enabled: bool) -> RemoteHostDetails {
        RemoteHostDetails {
            host: RemoteHost {
                id: RemoteHostId::from_uuid(Uuid::from_u128(n)),
                name: name.into(),
                base_url: format!("http://100.64.0.{n}:8642"),
                protocol: RemoteHostProtocol::HermesApi,
                enabled,
                status,
            },
            ssh: None,
            environment: None,
        }
    }

    fn ssh_host(n: u128, name: &str, address: &str, agent: SshAgent) -> RemoteHostDetails {
        RemoteHostDetails {
            host: RemoteHost {
                id: RemoteHostId::from_uuid(Uuid::from_u128(n)),
                name: name.into(),
                base_url: address.into(),
                protocol: RemoteHostProtocol::Ssh,
                enabled: true,
                status: RemoteHostStatus::Connected,
            },
            ssh: Some(SshOptions {
                agent,
                remote_dir: Some("~/work".into()),
                identity_file: None,
            }),
            environment: Some(SshEnvironment {
                os: "Darwin".into(),
                arch: "arm64".into(),
                git: true,
                claude: false,
                codex: true,
                python3: true,
            }),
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

    fn wire(submission: &FormSubmission) -> serde_json::Value {
        match submission {
            FormSubmission::Add(request) => serde_json::to_value(request).unwrap(),
            FormSubmission::Update(id, request) => {
                serde_json::json!({"id": id, "update": serde_json::to_value(request).unwrap()})
            }
            FormSubmission::Unchanged => serde_json::Value::Null,
        }
    }

    #[test]
    fn the_picker_offers_this_computer_and_cloud_when_there_are_no_hosts() {
        assert_eq!(
            labels(&location_options(true, None, &[])),
            [
                ("この Mac".into(), None, false),
                ("Cloud".into(), None, false),
            ]
        );
        assert_eq!(
            labels(&location_options(false, None, &[])),
            [("この Mac".into(), None, false)]
        );
    }

    #[test]
    fn the_picker_shows_only_names_for_connected_hosts_and_omits_disabled_hosts() {
        let hosts = [
            host(1, "build-01", RemoteHostStatus::Connected, true),
            host(2, "retired", RemoteHostStatus::Connected, false),
            ssh_host(3, "dev-ubuntu", "spark", SshAgent::Claude),
            ssh_host(4, "gpu", "gpu", SshAgent::Codex),
        ];
        let options = location_options(true, None, &hosts);
        assert_eq!(
            labels(&options),
            [
                ("この Mac".into(), None, false),
                ("Cloud".into(), None, false),
                ("build-01".into(), None, false),
                ("dev-ubuntu".into(), None, false),
                ("gpu".into(), None, false),
            ]
        );
        assert_eq!(
            options
                .iter()
                .map(|row| row.label.icon())
                .collect::<Vec<_>>(),
            ["laptop", "cloud", "server", "server", "server"]
        );
        assert_eq!(
            choose_location(&options[3]),
            Some(LocationChoice::Select(ExecutionLocation::RemoteHost(
                hosts[2].host.id
            )))
        );
    }

    #[test]
    fn unavailable_hosts_only_offer_a_check_until_connected() {
        for status in [
            RemoteHostStatus::Offline,
            RemoteHostStatus::NeedsAuth,
            RemoteHostStatus::NeedsUpdate,
        ] {
            let mut registry = RemoteHostRegistry::default();
            let details = host(1, "build-box", status, true);
            let id = details.host.id;
            registry.apply_saved(details);
            let options = location_options(false, None, registry.hosts());
            assert!(options[1].disabled);
            assert_eq!(
                choose_location(&options[1]),
                Some(LocationChoice::Check(id))
            );
            let pending_list = registry.begin_load();
            let stale_hosts = registry.hosts().to_vec();
            assert!(registry.begin_check(id));
            assert!(!registry.begin_check(id));
            registry.apply_check(
                id,
                Ok(RemoteHostProbe {
                    status: RemoteHostStatus::Connected,
                    environment: None,
                }),
            );
            assert!(!registry.apply_list(pending_list, Ok(stale_hosts)));
            let options = location_options(false, None, registry.hosts());
            assert!(!options[1].disabled);
            assert_eq!(
                choose_location(&options[1]),
                Some(LocationChoice::Select(ExecutionLocation::RemoteHost(id)))
            );
        }
    }

    #[test]
    fn cloud_explains_local_only_agents_in_a_tooltip() {
        for executor in [
            BaseCodingAgent::Antigravity,
            BaseCodingAgent::Gemini,
            BaseCodingAgent::Grok,
            BaseCodingAgent::Hermes,
        ] {
            assert!(!crate::runtime_options::runs_in_cloud(executor));
            let agent = executor.label();
            let options = location_options(true, Some(agent), &[]);
            assert_eq!(options[0].tooltip(Locale::Ja), None);
            assert!(options[1].disabled);
            assert_eq!(choose_location(&options[1]), None);
            assert_eq!(
                options[1].tooltip(Locale::Ja),
                Some(format!("{agent} はこの Mac のみ対応"))
            );
            assert_eq!(
                options[1].tooltip(Locale::En),
                Some(format!("{agent} runs on this Mac only"))
            );
        }
    }

    #[test]
    fn search_matches_only_the_displayed_name() {
        let hosts = [
            host(1, "build-01", RemoteHostStatus::Connected, true),
            host(2, "staging-02", RemoteHostStatus::Offline, true),
            ssh_host(3, "spark", "spark", SshAgent::Codex),
        ];
        let options = location_options(true, None, &hosts);
        for (query, expected) in [
            (" BUILD ", "build-01"),
            ("stag", "staging-02"),
            ("clou", "Cloud"),
            ("この", "この Mac"),
        ] {
            let filtered = filter_options(options.clone(), query, Locale::Ja);
            assert_eq!(filtered.len(), 1);
            assert_eq!(filtered[0].label.text(Locale::Ja), expected);
        }
        for query in ["ssh", "Hermes", "Codex"] {
            assert!(filter_options(options.clone(), query, Locale::En).is_empty());
        }
        assert_eq!(filter_options(options.clone(), " ", Locale::En), options);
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
    fn an_ssh_host_shows_its_own_agent_and_a_hermes_host_none() {
        let spark = ssh_host(1, "spark", "spark", SshAgent::Claude);
        assert_eq!(host_agent(&spark), Some(SshAgent::Claude));
        assert_eq!(
            agent_executor(SshAgent::Claude),
            BaseCodingAgent::ClaudeCode
        );
        assert_eq!(agent_executor(SshAgent::Codex), BaseCodingAgent::Codex);
        assert_eq!(agent_label(SshAgent::Claude), "Claude Code");
        // A flattened, empty SSH section on a Hermes host means nothing.
        let ops = RemoteHostDetails {
            ssh: Some(SshOptions::default()),
            ..host(2, "ops", RemoteHostStatus::Connected, true)
        };
        assert_eq!(host_agent(&ops), None);
    }

    #[test]
    fn chips_show_the_host_name_or_its_short_id_when_it_is_gone() {
        let mut registry = RemoteHostRegistry::default();
        let revision = registry.begin_load();
        let build = host(1, "build-01", RemoteHostStatus::Connected, true);
        let spark = ssh_host(2, "spark", "spark", SshAgent::Codex);
        registry.apply_list(revision, Ok(vec![build.clone(), spark.clone()]));
        assert_eq!(
            location_label(ExecutionLocation::RemoteHost(build.host.id), &registry),
            LocationLabel::Host("build-01".into())
        );
        assert_eq!(
            location_label(ExecutionLocation::RemoteHost(spark.host.id), &registry)
                .text(Locale::Ja),
            "spark"
        );
        registry.apply_removed(build.host.id);
        assert_eq!(
            location_label(ExecutionLocation::RemoteHost(build.host.id), &registry),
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
        let build = ssh_host(1, "build-01", "build-01", SshAgent::Codex);
        assert!(registry.apply_list(second, Ok(vec![build.clone()])));
        let third = registry.begin_load();
        registry.apply_list(third, Err("offline".into()));
        assert_eq!(registry.hosts()[0].host, build.host);
        assert_eq!(registry.error.as_deref(), Some("offline"));
        assert!(registry.begin_check(build.host.id));
        assert!(!registry.begin_check(build.host.id));
        assert!(registry.checking(build.host.id));
        registry.apply_check(build.host.id, Err("timeout".into()));
        assert!(!registry.checking(build.host.id));
        assert_eq!(registry.hosts()[0].host.status, RemoteHostStatus::Offline);
        assert_eq!(registry.hosts()[0].environment, None);
        registry.apply_check(
            build.host.id,
            Ok(RemoteHostProbe {
                status: RemoteHostStatus::Connected,
                environment: build.environment.clone(),
            }),
        );
        assert_eq!(registry.hosts()[0].environment, build.environment);
        registry.apply_saved(RemoteHostDetails {
            host: RemoteHost {
                name: "build-1".into(),
                ..build.host.clone()
            },
            ..build.clone()
        });
        assert_eq!(registry.hosts().len(), 1);
        assert_eq!(registry.hosts()[0].host.name, "build-1");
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
            "build-01 に再接続できません。3 時間応答がなかったため、実行に失敗しました。"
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
    fn host_rows_show_the_state_address_environment_and_agent() {
        let rows = [
            host(1, "build-01", RemoteHostStatus::Connected, true),
            host(2, "staging-02", RemoteHostStatus::Offline, true),
            host(3, "ops-bot", RemoteHostStatus::NeedsAuth, true),
            host(4, "old-box", RemoteHostStatus::NeedsUpdate, true),
            ssh_host(5, "air", "ssh://alice@air.local:2222", SshAgent::Codex),
        ]
        .iter()
        .map(|host| host_summary(Locale::Ja, host))
        .collect::<Vec<_>>();
        assert_eq!(
            rows,
            [
                (
                    StatusTone::Connected,
                    "接続済み · http://100.64.0.1:8642".to_string()
                ),
                (
                    StatusTone::Offline,
                    "オフライン · http://100.64.0.2:8642".to_string()
                ),
                (
                    StatusTone::Attention,
                    "認証が必要 · http://100.64.0.3:8642".to_string()
                ),
                (
                    StatusTone::Attention,
                    "更新が必要 · http://100.64.0.4:8642".to_string()
                ),
                (
                    StatusTone::Connected,
                    "接続済み · alice@air.local:2222 · macOS arm64 · Codex".to_string()
                ),
            ]
        );
        let offline = RemoteHostDetails {
            host: RemoteHost {
                status: RemoteHostStatus::Offline,
                ..ssh_host(6, "spark", "spark", SshAgent::Claude).host
            },
            ..ssh_host(6, "spark", "spark", SshAgent::Claude)
        };
        assert_eq!(
            host_summary(Locale::En, &offline).1,
            "Offline · spark · Claude Code"
        );
        assert_eq!(protocol_label(RemoteHostProtocol::Ssh), "SSH");
        assert_eq!(protocol_label(RemoteHostProtocol::HermesApi), "Hermes");
    }

    #[test]
    fn ssh_details_show_only_results_of_a_successful_probe() {
        let mut host = ssh_host(1, "dev-ubuntu", "dev-ubuntu", SshAgent::Codex);
        assert_eq!(
            probe_details(Locale::Ja, &host),
            [
                "SSH 接続 · 接続済み",
                "ホスト鍵が known_hosts と一致",
                "ツール · git · codex · python3",
                "作業ディレクトリ · ~/work",
            ]
        );
        host.host.status = RemoteHostStatus::Offline;
        assert_eq!(
            probe_details(Locale::En, &host),
            ["SSH connection · Offline"]
        );
    }

    #[test]
    fn a_new_host_is_ssh_and_needs_only_a_name_and_a_destination() {
        let form = HostForm::new_host();
        assert_eq!(form.protocol, RemoteHostProtocol::Ssh);
        assert_eq!(
            form.validate(&[]).unwrap_err(),
            vec![FormError::NameMissing, FormError::SshAddressInvalid]
        );
        let mut form = HostForm::new_host();
        form.use_candidate("alice-work");
        assert_eq!(
            (form.name.as_str(), form.address.as_str()),
            ("alice-work", "alice-work")
        );
        form.remote_dir = " ~/src/app ".into();
        form.agent = SshAgent::Claude;
        assert_eq!(
            wire(&form.validate(&[]).unwrap()),
            serde_json::json!({
                "name": "alice-work",
                "base_url": "alice-work",
                "protocol": "ssh",
                "agent": "claude",
                "remote_dir": "~/src/app",
            })
        );
        // Another candidate replaces a name that came from a candidate, but
        // never one the person typed.
        form.use_candidate("spark");
        assert_eq!(form.name, "spark");
        form.name = "gpu".into();
        form.use_candidate("alice-work");
        assert_eq!(
            (form.name.as_str(), form.address.as_str()),
            ("gpu", "alice-work")
        );
    }

    #[test]
    fn ssh_destinations_are_aliases_or_user_at_host_and_never_options() {
        for (typed, stored) in [
            ("spark", "spark"),
            (" build.local ", "build.local"),
            ("alice@air.local", "ssh://alice@air.local"),
            ("alice@air.local:2222", "ssh://alice@air.local:2222"),
            ("ssh://dev@box:22", "ssh://dev@box:22"),
            ("ssh://spark", "ssh://spark"),
            ("box:2200", "ssh://box:2200"),
            ("me@[::1]:2222", "ssh://me@[::1]:2222"),
        ] {
            assert_eq!(ssh_destination(typed).as_deref(), Some(stored), "{typed}");
        }
        for bad in [
            "",
            "-oProxyCommand=x",
            "a b",
            "box;id",
            "me@-l",
            "a@b@c",
            "box:0",
            "box:65536",
            "box:port",
            "ssh://box/path",
            "[::1",
            "$(id)",
        ] {
            assert_eq!(ssh_destination(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_hermes_host_needs_a_name_an_http_address_and_a_key() {
        let hermes = |name: &str, address: &str, key: &str| HostForm {
            protocol: RemoteHostProtocol::HermesApi,
            name: name.into(),
            address: address.into(),
            key: key.into(),
            ..HostForm::new_host()
        };
        assert_eq!(
            hermes("", "", "").validate(&[]).unwrap_err(),
            vec![
                FormError::NameMissing,
                FormError::AddressInvalid,
                FormError::KeyMissing
            ]
        );
        for bad in ["100.64.0.2:8642", "ftp://box", "http://", "http://box/?a=1"] {
            assert_eq!(
                hermes("box", bad, "k").validate(&[]).unwrap_err(),
                vec![FormError::AddressInvalid],
                "{bad}"
            );
        }
        let submission = hermes("  build-01 ", " http://100.64.0.2:8642/ ", " sk-test ")
            .validate(&[])
            .unwrap();
        let FormSubmission::Add(request) = &submission else {
            panic!("add");
        };
        assert_eq!(request.protocol, RemoteHostProtocol::HermesApi);
        assert_eq!(
            request.host,
            AddRemoteHost {
                name: "build-01".into(),
                base_url: "http://100.64.0.2:8642".into(),
                key: "sk-test".into(),
            }
        );
        assert!(!format!("{submission:?}").contains("sk-test"));
    }

    #[test]
    fn names_are_unique_among_the_other_hosts() {
        let existing = host(1, "build-01", RemoteHostStatus::Connected, true);
        let mut form = HostForm::new_host();
        form.name = "BUILD-01".into();
        form.address = "spark".into();
        assert_eq!(
            form.validate(std::slice::from_ref(&existing)).unwrap_err(),
            vec![FormError::NameTaken]
        );
        // Editing a host keeps its own name, and the address the server
        // stored with a trailing slash is not a change.
        let existing = RemoteHostDetails {
            host: RemoteHost {
                base_url: "http://100.64.0.1:8642/".into(),
                ..existing.host
            },
            ..existing
        };
        let edit = HostForm::edit(&existing);
        assert!(matches!(
            edit.validate(std::slice::from_ref(&existing)),
            Ok(FormSubmission::Unchanged)
        ));
    }

    #[test]
    fn editing_never_shows_the_key_and_sends_only_what_changed() {
        let existing = host(1, "build-01", RemoteHostStatus::Connected, true);
        let mut form = HostForm::edit(&existing);
        assert_eq!(form.key, "");
        assert_eq!(form.address, "http://100.64.0.1:8642");
        form.address = "http://100.64.0.9:8642".into();
        let submission = form.validate(std::slice::from_ref(&existing)).unwrap();
        assert_eq!(
            wire(&submission)["update"],
            serde_json::json!({
                "base_url": "http://100.64.0.9:8642",
                "protocol": null,
                "agent": null,
                "remote_dir": null,
                "identity_file": null,
            })
        );
        form.key = "sk-new".into();
        let Ok(FormSubmission::Update(_, update)) = form.validate(std::slice::from_ref(&existing))
        else {
            panic!("update");
        };
        assert_eq!(update.host.key.as_deref(), Some("sk-new"));
        assert!(!format!("{form:?}").contains("sk-new"));
    }

    #[test]
    fn editing_an_ssh_host_sends_changed_options_and_resets_an_emptied_path() {
        let existing = ssh_host(1, "air", "ssh://alice@air.local:2222", SshAgent::Codex);
        let mut form = HostForm::edit(&existing);
        assert_eq!(form.protocol, RemoteHostProtocol::Ssh);
        assert_eq!(form.address, "alice@air.local:2222");
        assert_eq!(form.remote_dir, "~/work");
        assert!(matches!(
            form.validate(std::slice::from_ref(&existing)),
            Ok(FormSubmission::Unchanged)
        ));
        form.agent = SshAgent::Claude;
        form.remote_dir = String::new();
        form.identity_file = "~/.ssh/air_ed25519".into();
        form.key = "ignored".into();
        let submission = form.validate(std::slice::from_ref(&existing)).unwrap();
        assert_eq!(
            wire(&submission)["update"],
            serde_json::json!({
                "protocol": null,
                "agent": "claude",
                "remote_dir": "",
                "identity_file": "~/.ssh/air_ed25519",
            })
        );
        form.identity_file = "a\nb".into();
        assert_eq!(
            form.validate(std::slice::from_ref(&existing)).unwrap_err(),
            vec![FormError::PathInvalid]
        );
    }

    #[test]
    fn form_errors_read_in_both_languages() {
        assert_eq!(
            FormError::SshAddressInvalid.text(Locale::En),
            "Enter an SSH alias or user@host[:port] as the destination."
        );
        assert_eq!(
            FormError::NameMissing.text(Locale::Ja),
            "名前を入力してください。"
        );
        assert_eq!(
            state_text(Locale::Ja, RemoteHostStatus::Connected),
            "接続済み"
        );
        assert_eq!(state_text(Locale::En, RemoteHostStatus::Offline), "Offline");
    }
}
