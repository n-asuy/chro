//! Where a session runs its turns, and the remote hosts it can run them on.
//!
//! A remote host is a machine whose agent this computer drives over that
//! agent's HTTP API or SSH. It is an execution location beside this computer and
//! Cloud; the API is how chro talks to it, not a location of its own.

use std::{fmt, str::FromStr};

use serde::{de, Deserialize, Deserializer, Serialize, Serializer};

use crate::RemoteHostId;

/// Where a session runs its next turn. On the wire it is a string:
/// `"computer"`, `"cloud"`, or `"host:<uuid>"`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ExecutionLocation {
    #[default]
    Computer,
    Cloud,
    RemoteHost(RemoteHostId),
}

const HOST_PREFIX: &str = "host:";

impl ExecutionLocation {
    /// The host the session runs on, when it runs on one.
    pub fn remote_host(self) -> Option<RemoteHostId> {
        match self {
            Self::RemoteHost(id) => Some(id),
            Self::Computer | Self::Cloud => None,
        }
    }
}

impl fmt::Display for ExecutionLocation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Computer => formatter.write_str("computer"),
            Self::Cloud => formatter.write_str("cloud"),
            Self::RemoteHost(id) => write!(formatter, "{HOST_PREFIX}{id}"),
        }
    }
}

/// A location string that is none of the known forms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidExecutionLocation(pub String);

impl fmt::Display for InvalidExecutionLocation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "invalid execution location '{}'; use computer, cloud, or host:<id>",
            self.0
        )
    }
}

impl std::error::Error for InvalidExecutionLocation {}

impl FromStr for ExecutionLocation {
    type Err = InvalidExecutionLocation;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "computer" => Ok(Self::Computer),
            "cloud" => Ok(Self::Cloud),
            _ => value
                .strip_prefix(HOST_PREFIX)
                .and_then(|id| id.parse().ok())
                .map(Self::RemoteHost)
                .ok_or_else(|| InvalidExecutionLocation(value.to_string())),
        }
    }
}

impl Serialize for ExecutionLocation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ExecutionLocation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        value.parse().map_err(de::Error::custom)
    }
}

/// How chro talks to a remote host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteHostProtocol {
    /// The Hermes agent's HTTP API (`/v1/runs` and its event stream).
    #[default]
    HermesApi,
    #[serde(alias = "Ssh")]
    Ssh,
}

/// Whether a host answers, derived from a probe and never stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteHostStatus {
    Connected,
    /// The host did not answer, or answered without the runs API.
    Offline,
    /// The host refused the API key.
    NeedsAuth,
    /// The host runs a Hermes older than 0.23.
    NeedsUpdate,
}

/// A configured remote host as the desktop and the CLI see it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHost {
    pub id: RemoteHostId,
    pub name: String,
    pub base_url: String,
    #[serde(default)]
    pub protocol: RemoteHostProtocol,
    pub enabled: bool,
    pub status: RemoteHostStatus,
}

/// `POST /rpc/remote-hosts`: the host is probed before it is saved.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddRemoteHost {
    pub name: String,
    pub base_url: String,
    /// The host's API key. Kept in the OS keychain, never echoed back.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
}

/// `PATCH /rpc/remote-hosts/:id`: only the fields present change.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateRemoteHost {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// SSH uses `base_url` for an OpenSSH alias or ssh://[user@]host[:port].
/// The identity is a local file path, never the key's contents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SshAgent {
    #[default]
    Codex,
    Claude,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshOptions {
    #[serde(default)]
    pub agent: SshAgent,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "working_directory"
    )]
    pub remote_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "key_path")]
    pub identity_file: Option<String>,
}

/// Extended RPC envelopes keep the original Rust struct literals usable.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AddRemoteHostRequest {
    #[serde(flatten)]
    pub host: AddRemoteHost,
    #[serde(default)]
    pub protocol: RemoteHostProtocol,
    #[serde(flatten)]
    pub ssh: SshOptions,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateRemoteHostRequest {
    #[serde(flatten)]
    pub host: UpdateRemoteHost,
    #[serde(default)]
    pub protocol: Option<RemoteHostProtocol>,
    #[serde(default)]
    pub agent: Option<SshAgent>,
    /// An empty string resets either path to its default.
    #[serde(default, alias = "working_directory")]
    pub remote_dir: Option<String>,
    #[serde(default, alias = "key_path")]
    pub identity_file: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshEnvironment {
    pub os: String,
    pub arch: String,
    pub git: bool,
    pub claude: bool,
    pub codex: bool,
    pub python3: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemoteHostDetails {
    #[serde(flatten)]
    pub host: RemoteHost,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshOptions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<SshEnvironment>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemoteHostProbe {
    pub status: RemoteHostStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<SshEnvironment>,
}

/// A concrete, unregistered alias. Discovery does not connect to the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshHostCandidate {
    pub alias: String,
}

/// Keys never reach logs through a derived `Debug`.
impl fmt::Debug for AddRemoteHost {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AddRemoteHost")
            .field("name", &self.name)
            .field("base_url", &self.base_url)
            .field("key", &"<redacted>")
            .finish()
    }
}

impl fmt::Debug for UpdateRemoteHost {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("UpdateRemoteHost")
            .field("name", &self.name)
            .field("base_url", &self.base_url)
            .field("key", &self.key.as_ref().map(|_| "<redacted>"))
            .field("enabled", &self.enabled)
            .finish()
    }
}

/// `POST /rpc/remote-hosts/:id/check`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHostCheck {
    pub status: RemoteHostStatus,
}

/// A running remote turn's connection: `GET /rpc/remote-hosts/turns/:run_id`.
/// After the host's event stream drops, the turn polls the run's status until
/// it ends; `POST …/reconnect` polls at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteTurnConnection {
    pub connected: bool,
    #[serde(default)]
    pub disconnected_since: Option<chrono::DateTime<chrono::Utc>>,
}

/// Where a session runs: `GET /rpc/cloud/sessions/:task_id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLocationResponse {
    pub location: ExecutionLocation,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn locations_travel_as_strings() {
        let id = RemoteHostId(Uuid::from_u128(7));
        for (location, wire) in [
            (ExecutionLocation::Computer, json!("computer")),
            (ExecutionLocation::Cloud, json!("cloud")),
            (
                ExecutionLocation::RemoteHost(id),
                json!("host:00000000-0000-0000-0000-000000000007"),
            ),
        ] {
            assert_eq!(serde_json::to_value(location).unwrap(), wire);
            assert_eq!(
                serde_json::from_value::<ExecutionLocation>(wire).unwrap(),
                location
            );
        }
        assert_eq!(ExecutionLocation::default(), ExecutionLocation::Computer);
    }

    #[test]
    fn malformed_locations_are_refused() {
        for wire in ["", "Computer", "host:", "host:not-a-uuid", "laptop"] {
            assert!(
                serde_json::from_value::<ExecutionLocation>(json!(wire)).is_err(),
                "{wire}"
            );
            assert_eq!(
                wire.parse::<ExecutionLocation>(),
                Err(InvalidExecutionLocation(wire.to_string()))
            );
        }
    }

    #[test]
    fn host_records_use_snake_case_values() {
        let host = RemoteHost {
            id: RemoteHostId(Uuid::nil()),
            name: "ops-box".into(),
            base_url: "http://100.64.0.2:8642".into(),
            protocol: RemoteHostProtocol::HermesApi,
            enabled: true,
            status: RemoteHostStatus::NeedsAuth,
        };
        let wire = serde_json::to_value(&host).unwrap();
        assert_eq!(wire["protocol"], "hermes_api");
        assert_eq!(wire["status"], "needs_auth");
        assert_eq!(serde_json::from_value::<RemoteHost>(wire).unwrap(), host);
    }

    #[test]
    fn legacy_hosts_default_to_http_and_ssh_needs_no_api_key() {
        let legacy: RemoteHost = serde_json::from_value(json!({
            "id": Uuid::nil(), "name":"box", "base_url":"https://box",
            "status":"connected", "enabled":true
        }))
        .unwrap();
        assert_eq!(legacy.protocol, RemoteHostProtocol::HermesApi);
        let request: AddRemoteHostRequest = serde_json::from_value(json!({
            "protocol":"ssh","name":"box","base_url":"ssh://me@box:22","remote_dir":"~/work"
        }))
        .unwrap();
        assert_eq!(request.protocol, RemoteHostProtocol::Ssh);
        assert_eq!(request.ssh.remote_dir.as_deref(), Some("~/work"));
        assert!(request.host.key.is_empty());
    }

    #[test]
    fn keys_never_show_in_debug_output() {
        let add = AddRemoteHost {
            name: "h".into(),
            base_url: "http://h".into(),
            key: "sk-secret".into(),
        };
        let update = UpdateRemoteHost {
            key: Some("sk-secret".into()),
            ..UpdateRemoteHost::default()
        };
        assert!(!format!("{add:?}{update:?}").contains("sk-secret"));
        assert_eq!(
            serde_json::to_value(UpdateRemoteHost {
                enabled: Some(false),
                ..UpdateRemoteHost::default()
            })
            .unwrap(),
            json!({"enabled": false})
        );
    }
}
