//! Desktop-owned credentials and the transport to a session's remote server.
mod auth;
pub mod checkout;
pub(crate) mod credential_build;
mod git;
pub mod lfs;
pub mod transport;
pub mod workstate;
pub use auth::{
    begin_sign_in, cancel_sign_in, sign_in, sign_out, start_sign_in, status, validate_url,
    CloudSettings, CloudStatus,
};
pub use git::{git, git_env, git_output};

use anyhow::{bail, Context, Result};
use reqwest::{Client, Method};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Clone)]
pub struct CloudClient {
    client: Client,
    pub settings: CloudSettings,
    token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Instance {
    pub id: String,
    #[serde(default, deserialize_with = "nullable_string")]
    pub session_id: String,
    pub state: String,
    #[serde(default, deserialize_with = "nullable_string")]
    pub endpoint: String,
    #[serde(default = "default_size")]
    pub size: String,
    #[serde(default)]
    pub desired_size: Option<String>,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub session_ids: Vec<String>,
    #[serde(default)]
    pub monthly_usage: Option<CloudMonthlyUsage>,
    #[serde(default)]
    pub failure_reason: Option<String>,
}

pub use server_contract::CloudVmMonthlyUsage as CloudMonthlyUsage;

fn default_size() -> String {
    "medium".into()
}

fn nullable_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

pub(crate) fn urlencoding_component(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn segment(id: &str) -> Result<String> {
    if matches!(id.trim(), "" | "." | "..") {
        bail!("Invalid Cloud identifier");
    }
    Ok(urlencoding_component(id))
}

impl Instance {
    fn validate(&self, id: &str, session: Option<&str>) -> Result<()> {
        if self.id != id {
            bail!("Cloud returned another instance");
        }
        if session.is_some_and(|expected| self.session_id != expected) {
            bail!("Cloud returned an instance for another session");
        }
        if self.state == "ready" {
            auth::validate_url(&self.endpoint).context("Ready Cloud VM has no valid endpoint")?;
        }
        Ok(())
    }
}

/// Only guest RPCs carry this binding. Management and VM-wide calls use CloudClient.
pub struct SessionClient<'a> {
    client: &'a CloudClient,
    endpoint: &'a str,
    session: uuid::Uuid,
}

impl SessionClient<'_> {
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<reqwest::Response> {
        self.client
            .send(self.endpoint, method, path, body, Some(self.session))
            .await
    }

    pub async fn json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<T> {
        Ok(self.request(method, path, body).await?.json().await?)
    }
}

impl CloudClient {
    pub fn session<'a>(&'a self, endpoint: &'a str, session: uuid::Uuid) -> SessionClient<'a> {
        SessionClient {
            client: self,
            endpoint,
            session,
        }
    }

    pub async fn connect() -> Result<Self> {
        let settings = CloudSettings::load()?;
        let credential_settings = settings.clone();
        let token =
            tokio::task::spawn_blocking(move || auth::load_token(&credential_settings)).await??;
        Self::from_credentials(settings, token)
    }

    pub fn from_credentials(settings: CloudSettings, token: String) -> Result<Self> {
        auth::validate_url(&settings.control_plane_url)?;
        Ok(Self {
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(60))
                .build()?,
            settings,
            token,
        })
    }

    pub async fn request(
        &self,
        base: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<reqwest::Response> {
        self.send(base, method, path, body, None).await
    }

    async fn send(
        &self,
        base: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
        session: Option<uuid::Uuid>,
    ) -> Result<reqwest::Response> {
        auth::validate_url(base)?;
        let mut request = self
            .client
            .request(method, format!("{}{path}", base.trim_end_matches('/')))
            .header("cf-access-token", &self.token);
        if let Some(session) = session {
            request = request.header("X-Chro-Session-Id", session.to_string());
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.context("Cannot reach cloud service")?;
        let response = check_access(response).await?;
        match response.status().as_u16() {
            200..=299 => Ok(response),
            status => bail!(
                "Cloud service returned {status}: {}",
                response
                    .text()
                    .await
                    .unwrap_or_default()
                    .chars()
                    .take(512)
                    .collect::<String>()
            ),
        }
    }

    /// The session's repository on the machine at `endpoint`, reached with
    /// this client's sign-in.
    pub fn remote(&self, endpoint: &str, session: uuid::Uuid) -> Result<transport::Remote> {
        auth::validate_url(endpoint)?;
        Ok(transport::Remote::new(
            endpoint,
            session,
            self.token.clone(),
        ))
    }

    pub async fn json<T: DeserializeOwned>(
        &self,
        base: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<T> {
        Ok(self.request(base, method, path, body).await?.json().await?)
    }

    pub async fn instance(&self, session_id: &str) -> Result<Instance> {
        segment(session_id)?;
        let base = &self.settings.control_plane_url;
        let instance: Instance = self
            .json(
                base,
                Method::POST,
                "/v1/instances",
                Some(json!({"session_id": session_id})),
            )
            .await?;
        self.wait_for_vm(instance, Some(session_id)).await
    }

    /// A machine-wide sign-in may outlive the last associated session.
    pub async fn wake_for_sign_in(&self, vm: Instance) -> Result<Instance> {
        self.wait_for_vm(vm, None).await
    }

    async fn wait_for_vm(&self, mut instance: Instance, session: Option<&str>) -> Result<Instance> {
        let base = &self.settings.control_plane_url;
        let id = instance.id.clone();
        let path = format!("/v1/instances/{}", segment(&id)?);
        let poll = session
            .map(segment)
            .transpose()?
            .map(|s| format!("{path}?session_id={s}"));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
        let mut waking = false;
        loop {
            instance.validate(&id, session)?;
            match instance.state.as_str() {
                "ready" => {
                    self.wait_until_serving(&instance.endpoint, deadline)
                        .await?;
                    return Ok(instance);
                }
                "sleeping" if !waking => {
                    waking = true;
                    instance = match session {
                        Some(session_id) => {
                            self.json(
                                base,
                                Method::POST,
                                &format!("{path}/wake"),
                                Some(json!({"session_id": session_id})),
                            )
                            .await?
                        }
                        None => self.wake_vm(&id).await?,
                    };
                    continue;
                }
                "failed" | "destroying" => bail!(
                    "Cloud instance {}: {}",
                    instance.state,
                    instance.failure_reason.unwrap_or_default()
                ),
                "sleeping" | "provisioning" | "starting" | "stopping" | "resizing" => {}
                other => bail!("Unknown cloud instance state: {other}"),
            }
            pause_before(deadline).await?;
            instance = match &poll {
                Some(path) => self.json(base, Method::GET, path, None).await?,
                None => self
                    .vm_summary()
                    .await?
                    .context("Cloud VM no longer exists")?,
            };
        }
    }

    /// Read only the owner's ledger. Never contact a guest to discover its state.
    pub async fn vm_summary(&self) -> Result<Option<Instance>> {
        let response: Value = self
            .json(
                &self.settings.control_plane_url,
                Method::GET,
                "/v1/instances",
                None,
            )
            .await?;
        let instance: Option<Instance> = if let Some(one) = response.get("instance") {
            Option::deserialize(one)?
        } else {
            let mut instances: Vec<Instance> = Vec::deserialize(&response["instances"])?;
            if instances.len() > 1 {
                bail!("Cloud returned multiple instances for one owner");
            }
            instances.pop()
        };
        if let Some(vm) = &instance {
            segment(&vm.id)?;
            vm.validate(&vm.id, None)?;
        }
        Ok(instance)
    }

    async fn vm_action(&self, id: &str, action: &str, body: Value) -> Result<Instance> {
        let path = format!("/v1/instances/{}/{action}", segment(id)?);
        let vm: Instance = self
            .json(
                &self.settings.control_plane_url,
                Method::POST,
                &path,
                Some(body),
            )
            .await?;
        vm.validate(id, None)?;
        Ok(vm)
    }

    pub async fn wake_vm(&self, id: &str) -> Result<Instance> {
        self.vm_action(id, "wake", json!({})).await
    }

    pub async fn sleep_vm(&self, id: &str, revision: u64) -> Result<Instance> {
        self.vm_action(id, "sleep", json!({"scope":"instance","revision":revision}))
            .await
    }

    pub async fn resize_vm(&self, id: &str, size: &str, revision: u64) -> Result<Instance> {
        self.vm_action(id, "resize", json!({"size":size,"revision":revision}))
            .await
    }

    pub async fn reset_vm(&self, id: &str, revision: u64) -> Result<()> {
        self.request(
            &self.settings.control_plane_url,
            Method::DELETE,
            &format!("/v1/instances/{}", segment(id)?),
            Some(json!({"scope":"instance","revision":revision})),
        )
        .await?;
        Ok(())
    }

    pub async fn detach_session(&self, id: &str, session_id: &str) -> Result<()> {
        self.request(
            &self.settings.control_plane_url,
            Method::DELETE,
            &format!(
                "/v1/instances/{}/sessions/{}",
                segment(id)?,
                segment(session_id)?
            ),
            None,
        )
        .await?;
        Ok(())
    }

    /// A ready instance is a machine that is on. Its server comes up a moment
    /// later, and until then the gateway can only answer with an error.
    async fn wait_until_serving(
        &self,
        endpoint: &str,
        deadline: tokio::time::Instant,
    ) -> Result<()> {
        let health = auth::validate_url(endpoint)?.join("/health")?;
        loop {
            let answer = self
                .client
                .get(health.clone())
                .header("cf-access-token", &self.token)
                .timeout(Duration::from_secs(10))
                .send()
                .await;
            if let Ok(response) = answer {
                if check_access(response).await?.status().is_success() {
                    return Ok(());
                }
            }
            pause_before(deadline).await?;
        }
    }
}

/// Where a person watches and operates the instance's display. One host serves
/// the server and the screen, so the screen's socket lives under its path too.
pub fn screen_url(instance: &Instance) -> Result<String> {
    let mut url = auth::validate_url(&instance.endpoint)?.join("/_screen/vnc.html")?;
    let session = segment(&instance.session_id)?;
    url.query_pairs_mut()
        .append_pair("session_id", &instance.session_id)
        .append_pair("autoconnect", "1")
        .append_pair("resize", "scale")
        .append_pair("path", &format!("_screen/websockify?session_id={session}"));
    Ok(url.into())
}

/// Waits between two looks at an instance that is still coming up.
async fn pause_before(deadline: tokio::time::Instant) -> Result<()> {
    if tokio::time::Instant::now() >= deadline {
        bail!("Cloud instance took too long to become ready. Retry this session.");
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    Ok(())
}

/// The edge answers a stale token by sending it to the login page, and a
/// token whose account the policy excludes with 403. Either way the stored
/// token is useless, so it is dropped and the person signs in again.
async fn check_access(response: reqwest::Response) -> Result<reqwest::Response> {
    let message = match response.status().as_u16() {
        301 | 302 | 303 | 307 | 308 | 401 => "Cloud sign-in expired. Sign in again.",
        403 => "This account cannot use cloud sessions",
        404 => bail!("Cloud resource or session mapping not found (404)"),
        409 => bail!(
            "Cloud conflict (409): {}",
            response.text().await.unwrap_or_default()
        ),
        _ => return Ok(response),
    };
    let _ = auth::sign_out().await;
    bail!(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn gateway_requests_use_client_token() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let edge = tokio::spawn(async move {
            for bound in [true, false] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = vec![0; 8192];
                let size = socket.read(&mut bytes).await.unwrap();
                let request = String::from_utf8_lossy(&bytes[..size]).to_lowercase();
                assert!(request.contains("cf-access-token: test-token\r\n"));
                assert!(!request.contains("cf-access-jwt-assertion"));
                assert_eq!(request.contains("x-chro-session-id:"), bound);
                if bound {
                    assert!(
                        request.contains(&format!("x-chro-session-id: {}\r\n", uuid::Uuid::nil()))
                    );
                }
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await
                    .unwrap();
            }
        });
        let client = CloudClient {
            client: Client::new(),
            settings: CloudSettings {
                control_plane_url: base.clone(),
                audience: "test".into(),
                transfer_url: base.clone(),
            },
            token: "test-token".into(),
        };
        client
            .session(&base, uuid::Uuid::nil())
            .request(Method::GET, "/rpc/cloud/runs/run/snapshot", None)
            .await
            .unwrap();
        client
            .request(&base, Method::GET, "/rpc/agent-sign-in", None)
            .await
            .unwrap();
        edge.await.unwrap();
    }
    #[tokio::test]
    async fn per_session_create_carries_client_token_and_session_id() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let endpoint = base.clone();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = vec![0; 8192];
            let size = socket.read(&mut bytes).await.unwrap();
            let request = String::from_utf8_lossy(&bytes[..size]);
            assert!(request.starts_with("POST /v1/instances HTTP/1.1"));
            assert!(request
                .to_lowercase()
                .contains("cf-access-token: test-token"));
            assert!(request.contains("\"session_id\":\"session-one\""));
            let body = json!({"id": "instance-one", "session_id": "session-one", "state": "ready", "endpoint": endpoint}).to_string();
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            let (mut socket, _) = listener.accept().await.unwrap();
            assert!(
                socket.read(&mut bytes).await.unwrap() > 0,
                "health request arrived"
            );
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        });
        let client = CloudClient {
            client: Client::new(),
            settings: CloudSettings {
                control_plane_url: base,
                audience: "test".into(),
                transfer_url: "http://127.0.0.1".into(),
            },
            token: "test-token".into(),
        };
        assert_eq!(
            client.instance("session-one").await.unwrap().id,
            "instance-one"
        );
        server.await.unwrap();
    }

    #[test]
    fn the_screen_and_its_socket_stay_under_the_screen_path() {
        let instance = Instance {
            id: "instance-one".into(),
            session_id: "session-one".into(),
            state: "ready".into(),
            endpoint: "https://one.example.test".into(),
            size: default_size(),
            desired_size: None,
            revision: 0,
            session_ids: Vec::new(),
            monthly_usage: None,
            failure_reason: None,
        };
        assert_eq!(
            screen_url(&instance).unwrap(),
            "https://one.example.test/_screen/vnc.html?session_id=session-one&autoconnect=1&resize=scale&path=_screen%2Fwebsockify%3Fsession_id%3Dsession-one"
        );
    }
    #[tokio::test]
    async fn an_instance_is_handed_out_only_once_its_server_answers() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let endpoint = base.clone();
        let server = tokio::spawn(async move {
            let ready = json!({"id": "instance-one", "session_id": "session-one", "state": "ready", "endpoint": endpoint}).to_string();
            let mut paths = Vec::new();
            for (status, body) in [(200, ready.as_str()), (500, ""), (503, ""), (200, "{}")] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = vec![0; 8192];
                let size = socket.read(&mut bytes).await.unwrap();
                let request = String::from_utf8_lossy(&bytes[..size]).to_lowercase();
                assert!(request.contains("cf-access-token: test-token\r\n"));
                paths.push(request.split(" http/").next().unwrap().to_string());
                socket.write_all(format!("HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            }
            paths
        });
        let client = CloudClient {
            client: Client::new(),
            settings: CloudSettings {
                control_plane_url: base,
                audience: "test".into(),
                transfer_url: "http://127.0.0.1".into(),
            },
            token: "test-token".into(),
        };
        client.instance("session-one").await.unwrap();
        assert_eq!(
            server.await.unwrap(),
            [
                "post /v1/instances",
                "get /health",
                "get /health",
                "get /health"
            ]
        );
    }
}

#[cfg(test)]
mod vm_tests;
