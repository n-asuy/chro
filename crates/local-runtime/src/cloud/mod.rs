//! Desktop-owned credentials and the transport to a session's remote server.
mod auth;
pub mod checkout;
pub(crate) mod credential_build;
mod git;
pub mod lfs;
pub mod transport;
pub mod workstate;
pub use auth::{
    begin_sign_in, cancel_sign_in, sign_in, sign_out, start_sign_in, status, CloudSettings,
    CloudStatus,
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
    pub session_id: String,
    pub state: String,
    pub endpoint: String,
    pub failure_reason: Option<String>,
}

impl CloudClient {
    pub async fn connect() -> Result<Self> {
        let settings = CloudSettings::load()?;
        let credential_settings = settings.clone();
        let token =
            tokio::task::spawn_blocking(move || auth::load_token(&credential_settings)).await??;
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
        auth::validate_url(base)?;
        let mut request = self
            .client
            .request(method, format!("{}{path}", base.trim_end_matches('/')))
            .header("cf-access-token", &self.token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.context("Cannot reach cloud service")?;
        reject_signed_out(&response).await?;
        match response.status().as_u16() {
            200..=299 => Ok(response),
            409 => bail!("Cloud instance limit reached. Stop another cloud session and try again."),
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
        let base = &self.settings.control_plane_url;
        let mut instance: Instance = self
            .json(
                base,
                Method::POST,
                "/v1/instances",
                Some(json!({"session_id": session_id})),
            )
            .await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
        loop {
            if instance.session_id != session_id {
                bail!("Cloud returned an instance for another session");
            }
            match instance.state.as_str() {
                "ready" => {
                    self.wait_until_serving(&instance.endpoint, deadline)
                        .await?;
                    return Ok(instance);
                }
                "sleeping" => {
                    instance = self
                        .json(
                            base,
                            Method::POST,
                            &format!("/v1/instances/{}/wake", instance.id),
                            Some(json!({})),
                        )
                        .await?;
                }
                "failed" | "destroying" => bail!(
                    "Cloud instance {}: {}",
                    instance.state,
                    instance.failure_reason.unwrap_or_default()
                ),
                "provisioning" => {}
                other => bail!("Unknown cloud instance state: {other}"),
            }
            pause_before(deadline).await?;
            instance = self
                .json(
                    base,
                    Method::GET,
                    &format!("/v1/instances/{}", instance.id),
                    None,
                )
                .await?;
        }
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
                reject_signed_out(&response).await?;
                if response.status().is_success() {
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
    url.query_pairs_mut()
        .append_pair("autoconnect", "1")
        .append_pair("resize", "scale")
        .append_pair("path", "_screen/websockify");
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
async fn reject_signed_out(response: &reqwest::Response) -> Result<()> {
    let message = match response.status().as_u16() {
        301 | 302 | 303 | 307 | 308 | 401 => "Cloud sign-in expired. Sign in again.",
        403 => "This account cannot use cloud sessions",
        _ => return Ok(()),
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
            for _ in 0..1 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = vec![0; 8192];
                let size = socket.read(&mut bytes).await.unwrap();
                let request = String::from_utf8_lossy(&bytes[..size]).to_lowercase();
                assert!(request.contains("cf-access-token: test-token\r\n"));
                assert!(!request.contains("cf-access-jwt-assertion"));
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
            .request(&base, Method::GET, "/rpc/cloud/runs/run/snapshot", None)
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
            failure_reason: None,
        };
        assert_eq!(
            screen_url(&instance).unwrap(),
            "https://one.example.test/_screen/vnc.html?autoconnect=1&resize=scale&path=_screen%2Fwebsockify"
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
