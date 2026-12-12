//! `chro desktop ...`: read and steer one desktop window through the app's
//! local API, the window-scoped surface the app publishes beside the operator
//! API. Commands that change what the window shows answer once the window
//! shows it, with the layout it left.
//!
//! Each window writes a private discovery record with its own bearer token;
//! the selector flags pick one when several windows or app instances run.

use std::{process::ExitCode, time::Duration};

use clap::{Args, Subcommand};
use local_api::{DiscoveryRecord, DiscoverySelector};
use serde_json::{json, Value};
use server_contract::operator::{ErrorBody, ErrorCode, Meta};
use uuid::Uuid;

use server_contract::operator::routes;

use super::{
    client::{Answer, Client},
    output::{finish, Failure, Human, Mode},
};

const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// Which running desktop window to read. Without flags, the most recent one.
#[derive(Args, Debug, Clone, Default)]
pub struct DesktopSelector {
    /// Select one running desktop instance by ID
    #[arg(long, value_name = "UUID")]
    pub instance_id: Option<Uuid>,
    /// Select one desktop window by ID
    #[arg(long, value_name = "UUID")]
    pub window_id: Option<Uuid>,
    /// Select the desktop window that has this project open
    #[arg(long, value_name = "UUID")]
    pub ui_project_id: Option<Uuid>,
}

#[derive(Subcommand, Debug)]
pub enum DesktopCommand {
    /// Check that the selected window's local API answers
    Health,
    /// Show authoritative backend, worktree, agent and session status
    Status,
    /// Show the window's project and layout snapshot
    Project,
    /// Bring the window forward and open a session, project, or settings
    Open {
        /// home, session:<session>, project:<project>, settings, or
        /// settings:<section> (general, appearance, workspace, editor,
        /// notifications, mobile, mcp, agents, connections, developer)
        target: String,
        /// Then show this right-dock panel: files, search, or git
        #[arg(long)]
        panel: Option<String>,
    },
    /// Run a window action as its menu item or shortcut would: close-tab,
    /// next-tab, previous-tab, toggle-pane-maximize, close-window,
    /// toggle-fullscreen, minimize-window, zoom-window, switch-to-edge
    Action { name: String },
    /// Print the window's accessibility tree: every control with its role,
    /// label, and state
    Tree,
}

/// The `chro://` link for a target as the command line names it. Sessions
/// and projects are looked up through the operator API, so every selector
/// `chro session` takes works here too.
fn link(target: &str) -> Result<String, ErrorBody> {
    let usage = || {
        ErrorBody::new(
            ErrorCode::Usage,
            format!(
                "unknown target '{target}'; use home, session:<session>, project:<project>, settings, or settings:<section>"
            ),
        )
    };
    let (kind, selector) = target.split_once(':').unwrap_or((target, ""));
    let lookup = |route: &str| -> Result<Uuid, ErrorBody> {
        let client = Client::connect(None)?;
        let id = match route {
            "session" => {
                client
                    .call(&routes::SESSION, &[selector], &[], None)
                    .map_err(Failure::into_error)?
                    .result
                    .id
            }
            _ => {
                client
                    .call(&routes::PROJECT, &[selector], &[], None)
                    .map_err(Failure::into_error)?
                    .result
                    .id
            }
        };
        Ok(id)
    };
    match (kind, selector) {
        ("home", "") => Ok("chro://home".into()),
        ("settings", "") => Ok("chro://settings".into()),
        ("settings", section) => Ok(format!("chro://settings/{section}")),
        ("session", selector) if !selector.is_empty() => {
            Ok(format!("chro://task/{}", lookup("session")?))
        }
        ("project", selector) if !selector.is_empty() => {
            Ok(format!("chro://project/{}", lookup("project")?))
        }
        _ => Err(usage()),
    }
}

/// A local API answer, printed as it came for people as well as programs.
#[derive(Debug, serde::Serialize)]
#[serde(transparent)]
pub(crate) struct WindowState(Value);

impl Human for WindowState {
    fn human(&self) -> String {
        serde_json::to_string_pretty(&self.0).unwrap_or_default()
    }
}

pub(crate) fn run(command: DesktopCommand, selector: DesktopSelector, mode: Mode) -> ExitCode {
    let outcome = Window::connect(&selector).and_then(|window| match command {
        DesktopCommand::Health => window.get("/api/v1/healthz"),
        DesktopCommand::Status => window.status(),
        DesktopCommand::Project => window.project(),
        DesktopCommand::Open { target, panel } => window.post(
            "/api/v1/navigate",
            Some(json!({ "target": link(&target)?, "panel": panel })),
        ),
        DesktopCommand::Action { name } => window.post(&format!("/api/v1/actions/{name}"), None),
        DesktopCommand::Tree => window.get("/api/v1/accessibility"),
    });
    finish(
        mode,
        outcome.map(|state| Answer {
            result: WindowState(state),
            meta: Meta::local(),
        }),
    )
}

struct Window {
    discovery: DiscoveryRecord,
    agent: ureq::Agent,
}

impl Window {
    fn connect(selector: &DesktopSelector) -> Result<Self, ErrorBody> {
        // The window of this desktop profile: `CHRO_GPUI_DATA_DIR` picks an
        // isolated one, as it does for the app.
        let discovery = local_api::select_discovery(
            &settings::app_data_dir(),
            &DiscoverySelector {
                instance_id: selector.instance_id,
                window_id: selector.window_id,
                project_id: selector.ui_project_id,
            },
        )
        .map_err(|_| {
            ErrorBody::new(
                ErrorCode::RuntimeNotRunning,
                "no running desktop window matches the selector",
            )
            .with_next("chro open")
        })?;
        Ok(Self::at(discovery))
    }

    fn at(discovery: DiscoveryRecord) -> Self {
        // Window actions are non-idempotent: a peer closing an idle pooled
        // connection after its liveness check would lose a POST that cannot
        // safely be replayed. These short local commands use fresh sockets.
        let agent = ureq::AgentBuilder::new()
            .max_idle_connections(0)
            .timeout_connect(Duration::from_secs(5))
            .timeout(CALL_TIMEOUT)
            .build();
        Self { discovery, agent }
    }

    fn get(&self, path: &str) -> Result<Value, ErrorBody> {
        let url = format!("{}{path}", self.discovery.base_url);
        let response = self
            .agent
            .get(&url)
            .set(
                "Authorization",
                &format!("Bearer {}", self.discovery.bearer_token),
            )
            .call();
        Self::answer(&url, response)
    }

    fn post(&self, path: &str, body: Option<Value>) -> Result<Value, ErrorBody> {
        let url = format!("{}{path}", self.discovery.base_url);
        let request = self.agent.post(&url).set(
            "Authorization",
            &format!("Bearer {}", self.discovery.bearer_token),
        );
        let response = match body {
            Some(body) => request.send_json(body),
            None => request.call(),
        };
        Self::answer(&url, response)
    }

    fn answer(
        url: &str,
        response: Result<ureq::Response, ureq::Error>,
    ) -> Result<Value, ErrorBody> {
        match response {
            Ok(response) => response.into_json().map_err(|err| {
                ErrorBody::new(
                    ErrorCode::Internal,
                    format!("{url} answered with something other than JSON: {err}"),
                )
            }),
            Err(ureq::Error::Status(401, _)) => Err(ErrorBody::new(
                ErrorCode::Unauthorized,
                "the desktop window refused its discovery token; it may have been replaced",
            )),
            Err(ureq::Error::Status(status, response)) => {
                let text = response.into_string().unwrap_or_default();
                let message = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|body| body["error"]["message"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| format!("{url} answered {status}: {text}"));
                let code = match status {
                    400 => ErrorCode::InvalidRequest,
                    404 => ErrorCode::NotFound,
                    504 => ErrorCode::Timeout,
                    _ => ErrorCode::Internal,
                };
                Err(ErrorBody::new(code, message))
            }
            Err(ureq::Error::Transport(err)) => Err(ErrorBody::new(
                ErrorCode::Unreachable,
                format!("cannot reach the desktop window at {url}: {err}"),
            )),
        }
    }

    fn identity(&self) -> Value {
        json!({
            "instance_id": self.discovery.instance_id,
            "window_id": self.discovery.target.window_id,
            "project_ids": self.discovery.target.project_ids,
            "pid": self.discovery.pid,
            "started_at_unix_ms": self.discovery.started_at_unix_ms,
            "contract_revision": self.discovery.contract_revision,
        })
    }

    fn status(&self) -> Result<Value, ErrorBody> {
        let client = Client::connect(None)?;
        Ok(json!({
            "instance": self.identity(),
            "backend": client.call(&routes::STATUS, &[], &[], None).map_err(Failure::into_error)?.result,
            "worktrees": client.call(&routes::WORKTREES, &[], &[], None).map_err(Failure::into_error)?.result,
            "agents": client.call(&routes::AGENTS, &[], &[], None).map_err(Failure::into_error)?.result,
            "sessions": client.call(&routes::SESSIONS, &[], &[], None).map_err(Failure::into_error)?.result,
        }))
    }

    fn project(&self) -> Result<Value, ErrorBody> {
        Ok(json!({
            "instance": self.identity(),
            "layout_views": self.get("/api/v1/layout/views")?,
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::{extract::State, http::HeaderMap, routing::get, Json, Router};
    use local_api::DiscoveryTarget;

    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn every_request_uses_the_selected_window_token() {
        let headers = Arc::new(Mutex::new(Vec::new()));
        async fn route(
            State(headers): State<Arc<Mutex<Vec<String>>>>,
            request_headers: HeaderMap,
        ) -> Json<Value> {
            headers.lock().unwrap().push(
                request_headers
                    .get("authorization")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_owned(),
            );
            Json(json!({ "ok": true }))
        }
        let app = Router::new()
            .fallback(get(route))
            .with_state(headers.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let discovery = DiscoveryRecord {
            version: 3,
            base_url: format!("http://{address}"),
            pid: std::process::id(),
            instance_id: Uuid::new_v4(),
            started_at_unix_ms: 1,
            contract_revision: server_contract::CONTRACT_REV.into(),
            bearer_token: "window-secret".into(),
            target: DiscoveryTarget::default(),
        };
        let status = tokio::task::spawn_blocking(move || {
            let window = Window::at(discovery);
            window.get("/api/v1/healthz").unwrap();
            window.project().unwrap()
        })
        .await
        .unwrap();

        assert_eq!(status["layout_views"], json!({ "ok": true }));
        let captured = headers.lock().unwrap();
        assert_eq!(captured.len(), 2);
        assert!(captured
            .iter()
            .all(|header| header == "Bearer window-secret"));
    }

    #[test]
    fn targets_without_a_lookup_become_links() {
        assert_eq!(link("home").unwrap(), "chro://home");
        assert_eq!(link("settings").unwrap(), "chro://settings");
        assert_eq!(link("settings:editor").unwrap(), "chro://settings/editor");
        for bad in ["session:", "project", "inbox", "home:x"] {
            assert_eq!(link(bad).unwrap_err().code, ErrorCode::Usage, "{bad}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn local_api_errors_keep_their_code_and_message() {
        use axum::{http::StatusCode, routing::post};
        let app = Router::new()
            .route(
                "/api/v1/navigate",
                post(|Json(_body): Json<Value>| async {
                    (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "error": { "code": "not_found", "message": "Could not find task" } })),
                    )
                }),
            )
            .route(
                "/api/v1/actions/:name",
                post(|body: String| async move {
                    assert!(body.is_empty(), "a window action has no request body: {body}");
                    (
                        StatusCode::GATEWAY_TIMEOUT,
                        Json(json!({ "error": { "code": "timeout", "message": "slow" } })),
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let discovery = DiscoveryRecord {
            version: 3,
            base_url: format!("http://{address}"),
            pid: std::process::id(),
            instance_id: Uuid::new_v4(),
            started_at_unix_ms: 1,
            contract_revision: server_contract::CONTRACT_REV.into(),
            bearer_token: "t".into(),
            target: DiscoveryTarget::default(),
        };
        let (missing, slow) = tokio::task::spawn_blocking(move || {
            let window = Window::at(discovery);
            (
                window
                    .post("/api/v1/navigate", Some(json!({ "target": "chro://home" })))
                    .unwrap_err(),
                window.post("/api/v1/actions/close-tab", None).unwrap_err(),
            )
        })
        .await
        .unwrap();
        assert_eq!(missing.code, ErrorCode::NotFound);
        assert_eq!(missing.message, "Could not find task");
        assert_eq!(slow.code, ErrorCode::Timeout, "{slow:?}");
        assert_eq!(slow.message, "slow");
    }

    #[test]
    fn local_api_error_contract_under_parallel_load() {
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..25 {
                        local_api_errors_keep_their_code_and_message();
                    }
                });
            }
        });
    }

    /// A peer may close an idle HTTP/1 connection just as the next action
    /// arrives. A POST cannot safely be replayed after it has been sent.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn actions_do_not_reuse_an_idle_connection() {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        async fn request(socket: &mut tokio::net::TcpStream) {
            let mut reader = BufReader::new(socket);
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; length]).await.unwrap();
        }
        async fn answer(socket: &mut tokio::net::TcpStream, status: &str, message: &str) {
            let body = json!({"error": {"message": message}}).to_string();
            socket.write_all(format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ).as_bytes()).await.unwrap();
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let peer = tokio::spawn(async move {
            let (mut first, _) = listener.accept().await.unwrap();
            request(&mut first).await;
            answer(&mut first, "404 Not Found", "missing").await;
            // Keep the old socket open until the next request: this pins the
            // close race after the client's pooled-socket liveness check.
            let mut byte = [0];
            let accepted = tokio::select! {
                received = first.read(&mut byte) => {
                    if received.unwrap() != 0 {
                        first.shutdown().await.unwrap();
                        return;
                    }
                    listener.accept().await
                }
                accepted = listener.accept() => accepted,
            };
            let (mut second, _) = accepted.unwrap();
            request(&mut second).await;
            answer(&mut second, "504 Gateway Timeout", "slow").await;
        });
        let discovery = DiscoveryRecord {
            version: 3,
            base_url: format!("http://{address}"),
            pid: std::process::id(),
            instance_id: Uuid::new_v4(),
            started_at_unix_ms: 1,
            contract_revision: server_contract::CONTRACT_REV.into(),
            bearer_token: "t".into(),
            target: DiscoveryTarget::default(),
        };
        let slow = tokio::task::spawn_blocking(move || {
            let window = Window::at(discovery);
            assert_eq!(
                window
                    .post("/api/v1/navigate", Some(json!({})))
                    .unwrap_err()
                    .code,
                ErrorCode::NotFound
            );
            window.post("/api/v1/actions/close-tab", None).unwrap_err()
        })
        .await
        .unwrap();
        peer.await.unwrap();
        assert_eq!(slow.code, ErrorCode::Timeout, "{slow:?}");
        assert_eq!(slow.message, "slow");
    }

    #[test]
    fn no_matching_window_is_a_runtime_not_running_error() {
        let selector = DesktopSelector {
            instance_id: Some(Uuid::new_v4()),
            ..Default::default()
        };
        let error = Window::connect(&selector).err().unwrap();
        assert_eq!(error.code, ErrorCode::RuntimeNotRunning);
    }
}
