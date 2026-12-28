//! Discovery is a hint. Only an authenticated, compatible server may be
//! published to the window transports. A remote PID is never a local PID.
use std::{path::Path, sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use reqwest::{Client, Method, StatusCode, Url};
use serde::Deserialize;
use serde_json::Value;
use server_contract::operator::runtime_file;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

#[derive(Default, Clone)]
pub enum Endpoint {
    #[default]
    Local,
    Remote {
        url: String,
        token: String,
    },
}

impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Local => "Local",
            Self::Remote { .. } => "Remote [redacted]",
        })
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct BackendHealth {
    pub version: Option<String>,
    pub runtime_id: Option<String>,
    pub pid: Option<u32>,
    pub running_turns: Option<u32>,
    pub draining: bool,
}

#[derive(Clone, Copy)]
struct LocalProcess {
    pid: Pid,
    started: u64,
}

fn snapshot(pid: Pid) -> System {
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), ProcessRefreshKind::new());
    sys
}

impl LocalProcess {
    fn identify(pid: u32, published: u64) -> Option<Self> {
        if pid == 0 {
            return None;
        }
        let pid = Pid::from_u32(pid);
        let sys = snapshot(pid);
        let process = sys.process(pid)?;
        let started = process.start_time();
        // The server stamps the record during bootstrap, after acquiring
        // the database. Never accept a process born after that record.
        (process.status() != sysinfo::ProcessStatus::Zombie
            && started > 0
            && (started..=started.saturating_add(15)).contains(&published))
        .then_some(Self { pid, started })
    }

    fn get(self, sys: &System) -> Option<&sysinfo::Process> {
        sys.process(self.pid).filter(|p| {
            p.start_time() == self.started && p.status() != sysinfo::ProcessStatus::Zombie
        })
    }
}

pub struct Attachment {
    http: Client,
    url: String,
    token: Arc<str>,
    local: Option<LocalProcess>,
    identity: BackendHealth,
    operator_revision: String,
    registered: bool,
}

impl Attachment {
    fn new(
        raw: &str,
        token: &str,
        local: Option<LocalProcess>,
        identity: BackendHealth,
    ) -> Result<Self> {
        let url = Url::parse(raw)?;
        ensure!(
            matches!(url.scheme(), "http" | "https")
                && url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && url.path() == "/",
            "expected an HTTP(S) backend origin"
        );
        ensure!(
            local.is_none() || matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost")),
            "non-loopback local discovery"
        );
        ensure!(!token.trim().is_empty(), "missing backend credential");
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()?;
        Ok(Self {
            http,
            url: url.origin().ascii_serialization(),
            token: token.into(),
            local,
            identity,
            operator_revision: server_contract::operator::CONTRACT_REV.into(),
            registered: false,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.url
    }
    pub fn initial_health(&self) -> &BackendHealth {
        &self.identity
    }
    pub fn local_process_alive(&self) -> Option<bool> {
        self.local
            .map(|process| process.get(&snapshot(process.pid)).is_some())
    }

    pub(crate) async fn remote(url: &str, token: &str) -> Result<Self> {
        Self::new(url, token, None, BackendHealth::default())?
            .verify()
            .await
    }

    pub(crate) async fn verify(mut self) -> Result<Self> {
        let health = self.checked_health().await?;
        ensure!(
            self.local_process_alive() != Some(false),
            "backend process changed during attachment"
        );
        self.identity = health;
        crate::auth::register(&self.url, self.token.clone());
        self.registered = true;
        Ok(self)
    }

    /// Probe a candidate without registering its token or disturbing an
    /// existing attachment to the same origin.
    pub async fn probe_remote(url: &str, token: &str) -> Result<BackendHealth> {
        Self::new(url, token, None, BackendHealth::default())?
            .checked_health()
            .await
    }

    async fn checked_health(&self) -> Result<BackendHealth> {
        let (health, anonymous) = tokio::try_join!(self.health(), async {
            Ok::<_, anyhow::Error>(
                self.http
                    .get(format!("{}/health", self.url))
                    .send()
                    .await?
                    .status(),
            )
        })?;
        ensure!(
            matches!(anonymous, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN),
            "backend did not require authentication"
        );
        Ok(health)
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        let request = self
            .http
            .request(method, format!("{}{path}", self.url))
            .bearer_auth(&self.token);
        if path.starts_with("/v1/") {
            request.header(
                server_contract::operator::routes::HEADER_CONTRACT_REV,
                &self.operator_revision,
            )
        } else {
            request
        }
    }

    pub async fn health(&self) -> Result<BackendHealth> {
        let value: Value = self
            .request(Method::GET, "/health")
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let contract: server_contract::HealthResponse = serde_json::from_value(value.clone())?;
        ensure!(
            contract.supports_current_contract(),
            "incompatible backend contract"
        );
        let mut health: BackendHealth = serde_json::from_value(value)?;
        let expected = &self.identity;
        ensure!(
            health
                .pid
                .zip(expected.pid)
                .is_none_or(|(actual, expected)| actual == expected)
                && health
                    .runtime_id
                    .as_ref()
                    .zip(expected.runtime_id.as_ref())
                    .is_none_or(|(a, b)| a == b),
            "backend runtime changed"
        );
        health.pid = health.pid.or(expected.pid);
        health.runtime_id = health.runtime_id.or_else(|| expected.runtime_id.clone());
        health.version = health.version.or_else(|| expected.version.clone());
        Ok(health)
    }

    async fn operator_result<T: serde::de::DeserializeOwned>(
        &self,
        response: reqwest::Response,
    ) -> Result<T> {
        let envelope = response
            .error_for_status()?
            .json::<server_contract::operator::Envelope<T>>()
            .await?;
        ensure!(
            envelope
                .meta
                .runtime_id
                .as_ref()
                .zip(self.identity.runtime_id.as_ref())
                .is_none_or(|(a, b)| a == b),
            "operator runtime changed"
        );
        envelope
            .into_result()
            .map_err(|_| anyhow::anyhow!("backend rejected operator request"))
    }

    pub async fn backend(&self) -> Result<BackendHealth> {
        self.backend_status().await
    }

    pub async fn backend_status<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        self.operator_result(self.request(Method::GET, "/v1/backend").send().await?)
            .await
    }

    pub async fn logs(&self) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct Logs {
            lines: Vec<String>,
        }
        Ok(self.backend_logs::<Logs>().await?.lines)
    }

    pub async fn backend_logs<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        self.operator_result(self.request(Method::GET, "/v1/backend/logs").send().await?)
            .await
    }

    pub async fn backend_drain<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        self.operator_result(
            self.request(Method::POST, "/v1/backend/drain")
                .send()
                .await?,
        )
        .await
    }

    pub async fn drain(&self) -> Result<()> {
        let result: BackendHealth = self.backend_drain().await?;
        ensure!(result.draining, "backend did not accept drain");
        Ok(())
    }

    pub async fn stop(&self) -> Result<()> {
        self.backend_stop::<Value>().await.map(drop)
    }

    pub async fn backend_stop<T: serde::de::DeserializeOwned + Default>(&self) -> Result<T> {
        let response = self
            .request(Method::POST, "/v1/backend/stop")
            .timeout(Duration::from_secs(30))
            .send()
            .await?;
        if matches!(
            response.status(),
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
        ) {
            let local = self.local.context("remote backend does not support stop")?;
            // Only a legacy local server can take this path. Re-check the
            // credential and OS identity immediately before signalling it.
            self.health().await?;
            let sys = snapshot(local.pid);
            if let Some(process) = local.get(&sys) {
                #[cfg(unix)]
                ensure!(
                    process.kill_with(sysinfo::Signal::Term) == Some(true),
                    "SIGTERM failed"
                );
                #[cfg(windows)]
                ensure!(process.kill(), "backend termination failed");
            }
            Ok(T::default())
        } else {
            self.operator_result(response).await
        }
    }
}

impl Drop for Attachment {
    fn drop(&mut self) {
        if self.registered {
            crate::auth::unregister(&self.url, &self.token);
        }
    }
}

#[derive(Deserialize)]
struct Sidecar {
    schema_version: u32,
    #[serde(default)]
    contract_rev: String,
    pid: u32,
    base_url: String,
    token: String,
    #[serde(default)]
    runtime_id: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    started_at: Option<Value>,
}

pub(crate) fn discover(db: &Path) -> Result<Option<Attachment>> {
    let path = runtime_file::path_for_database(db);
    let (url, token, pid, started, runtime_id, version, operator_revision) =
        match runtime_file::read(&path) {
            Ok(r) => (
                r.url,
                r.owner_token,
                r.pid,
                r.started_at.timestamp() as u64,
                Some(r.runtime_id),
                Some(r.version),
                r.contract_rev,
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let file = match std::fs::File::open(
                    db.with_file_name(crate::process::DISCOVERY_FILE_NAME),
                ) {
                    Ok(file) => file,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    Err(e) => return Err(e.into()),
                };
                let Ok(r) = serde_json::from_reader::<_, Sidecar>(&file) else {
                    return Ok(None);
                };
                if r.schema_version != 1 {
                    return Ok(None);
                }
                let started = match r.started_at {
                    None => file
                        .metadata()?
                        .modified()?
                        .duration_since(std::time::UNIX_EPOCH)?
                        .as_secs(),
                    Some(Value::Number(value)) => value.as_u64().unwrap_or_default(),
                    Some(value) => {
                        // Modern sidecars use the runtime record's RFC3339 timestamp.
                        let record = serde_json::from_value::<runtime_file::RuntimeFile>(
                            serde_json::json!({
                                "started_at":value, "pid":r.pid,"url":r.base_url,"owner_token":r.token,
                                "runtime_id":r.runtime_id.as_deref().unwrap_or_default(),
                                "version":r.version.as_deref().unwrap_or_default(),"contract_rev":r.contract_rev
                            }),
                        );
                        let Ok(record) = record else { return Ok(None) };
                        record.started_at.timestamp() as u64
                    }
                };
                (
                    r.base_url,
                    r.token,
                    r.pid,
                    started,
                    r.runtime_id,
                    r.version,
                    r.contract_rev,
                )
            }
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => return Ok(None),
            Err(e) => return Err(e.into()),
        };
    let Some(local) = LocalProcess::identify(pid, started) else {
        return Ok(None);
    };
    let mut attachment = Attachment::new(
        &url,
        &token,
        Some(local),
        BackendHealth {
            pid: Some(pid),
            runtime_id,
            version,
            ..Default::default()
        },
    )?;
    // The operator revision and desktop RPC revision are independent.
    // The four bodyless lifecycle routes address the generation discovered
    // locally, even across an update. Verify RPC compatibility before use.
    if !operator_revision.is_empty() {
        attachment.operator_revision = operator_revision;
    }
    Ok(Some(attachment))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        attach_or_spawn, BackendConfig, BackendHandle, BackendProfile, BackendStartupStage,
    };
    use axum::{http::HeaderMap, Json, Router};
    use serde_json::json;

    async fn fixture_request(
        headers: HeaderMap,
        method: axum::http::Method,
        uri: axum::http::Uri,
    ) -> (StatusCode, Json<Value>) {
        if headers
            .get("authorization")
            .is_none_or(|h| h != "Bearer fixture")
        {
            return (StatusCode::UNAUTHORIZED, Json(Value::Null));
        }
        if uri.path().starts_with("/v1/") {
            assert_eq!(
                headers["chro-contract-rev"],
                server_contract::operator::CONTRACT_REV
            );
        }
        let result = match (method.as_str(), uri.path()) {
            ("GET", "/health") => {
                let mut h = json!(server_contract::HealthResponse::current());
                h["runtime_id"] = json!("test-rt");
                h["pid"] = json!(std::process::id());
                return (StatusCode::OK, Json(h));
            }
            ("GET", "/v1/backend") => json!({"running_turns":2}),
            ("GET", "/v1/backend/logs") => json!({"lines":["ready"]}),
            ("POST", "/v1/backend/drain") => json!({"draining":true}),
            ("POST", "/v1/backend/stop") => json!({"status":"stopping"}),
            _ => return (StatusCode::NOT_FOUND, Json(Value::Null)),
        };
        (
            StatusCode::OK,
            Json(
                json!({"ok":true,"result":result,"meta":{"contract_rev":"test","runtime_id":"test-rt"}}),
            ),
        )
    }

    async fn fixture() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().fallback(fixture_request);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn remote_never_spawns_and_scopes_operator_auth_to_the_attachment() {
        let url = fixture().await;
        let probe = Attachment::probe_remote(&url, "fixture").await.unwrap();
        assert_eq!(probe.runtime_id.as_deref(), Some("test-rt"));
        assert!(crate::auth::authorization_for_url(&url).is_none());
        let mut config = BackendConfig::new("unused".into()).with_endpoint(Endpoint::Remote {
            url: url.clone(),
            token: "fixture".into(),
        });
        config.binary = Some("missing".into());
        assert!(!format!("{config:?}").contains("fixture"));
        let process = attach_or_spawn(config, BackendHandle::new(), |stage| {
            assert_ne!(stage, BackendStartupStage::Spawned)
        })
        .await
        .unwrap();
        let server = process.attachment().unwrap();
        assert_eq!(server.local_process_alive(), None);
        assert_eq!(server.backend().await.unwrap().running_turns, Some(2));
        assert_eq!(server.logs().await.unwrap(), ["ready"]);
        server.drain().await.unwrap();
        server.stop().await.unwrap();
        assert!(crate::auth::authorization_for_url(&url).is_some());
        drop(process);
        assert!(crate::auth::authorization_for_url(&url).is_none());
        assert!(Attachment::remote(&url, "invalid").await.is_err());
    }

    #[tokio::test]
    async fn rejects_unprotected_and_incompatible_health_without_registering_a_token() {
        for public in [true, false] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let app = Router::new().fallback(move |headers: HeaderMap| async move {
                let mut response = server_contract::HealthResponse::current();
                if !public {
                    if !headers.contains_key("authorization") {
                        return (StatusCode::UNAUTHORIZED, Json(response));
                    }
                    response.capabilities.clear();
                }
                (StatusCode::OK, Json(response))
            });
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            assert!(Attachment::remote(&url, "fixture").await.is_err());
            assert!(crate::auth::authorization_for_url(&url).is_none());
        }
    }

    #[tokio::test]
    async fn local_attach_checks_process_birth_and_runtime_before_publishing() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db.sqlite");
        let url = fixture().await;
        let pid = std::process::id();
        let started = snapshot(Pid::from_u32(pid))
            .process(Pid::from_u32(pid))
            .unwrap()
            .start_time();
        let record = |started_at: u64, id: &str| {
            let body = json!({
                "schema_version":1, "pid":pid, "base_url":url,
                "token":"fixture", "runtime_id":id, "started_at":started_at
            });
            std::fs::write(dir.path().join("sidecar-v1.json"), body.to_string()).unwrap();
        };
        record(started - 1, "test-rt");
        assert!(discover(&db).unwrap().is_none());
        record(started, "other");
        assert!(discover(&db).unwrap().unwrap().verify().await.is_err());
        record(started, "test-rt");
        let mut config = BackendConfig::new(db).with_profile(BackendProfile::User);
        config.binary = Some(dir.path().join("absent"));
        let server = attach_or_spawn(config, BackendHandle::new(), |stage| {
            assert_ne!(stage, BackendStartupStage::Spawned)
        })
        .await
        .unwrap();
        assert_eq!(server.base_url(), url);
        drop(server);
        assert!(dir.path().join("sidecar-v1.json").exists());
    }
}
