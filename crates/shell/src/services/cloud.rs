//! Queued cloud operations share the backend supervisor's authenticated client.
use super::*;
use crate::cloud_sessions::AccessAction;
use backend_protocol::{CloudResolution, CloudResultChoice, CloudWaitingResult, ExecutionLocation};
use server_contract::{CloudStatus, CloudVmSize, CloudVmView};

#[derive(Clone, Debug)]
pub enum CloudOperation {
    Access(AccessAction),
    Location(TaskId),
    Vm,
    Wake,
    Sleep(u64),
    Resize(CloudVmSize, u64),
    Reset(u64),
    Agent {
        agent: String,
        action: String,
        code: Option<String>,
    },
    Screen(TaskId),
    /// Moves a started session; a move to Cloud needs a signed-in account.
    Move {
        task: TaskId,
        location: ExecutionLocation,
    },
    WaitingResult(TaskId),
    Resolve {
        task: TaskId,
        run: RunId,
        choice: CloudResultChoice,
    },
}
#[derive(Clone, Debug)]
pub struct CloudRequest {
    pub revision: u64,
    pub operation: CloudOperation,
}
pub enum CloudAnswer {
    Access(CloudStatus),
    Location(ExecutionLocation),
    Vm(Box<CloudVmView>),
    Screen(String),
    /// The move named in the request was made.
    Moved,
    Waiting(Option<CloudWaitingResult>),
    Resolved(CloudResolution),
}
pub struct CloudResult {
    pub request: CloudRequest,
    pub result: Result<CloudAnswer, String>,
}
#[derive(Default)]
pub(super) struct CloudBridge {
    pending: Vec<CloudRequest>,
    results: Vec<CloudResult>,
}
impl SharedApiState {
    pub fn request_cloud(&self, request: CloudRequest) {
        self.inner.lock().unwrap().cloud.pending.push(request);
        self.command_flush_notify.notify_one();
    }
    #[cfg(test)]
    pub fn take_cloud_requests(&self) -> Vec<CloudRequest> {
        std::mem::take(&mut self.inner.lock().unwrap().cloud.pending)
    }

    pub fn take_cloud_results(&self) -> Vec<CloudResult> {
        std::mem::take(&mut self.inner.lock().unwrap().cloud.results)
    }
}

async fn execute(
    client: &crate::services::backend::Backend,
    operation: &CloudOperation,
) -> anyhow::Result<CloudAnswer> {
    match operation {
        CloudOperation::Access(action) => {
            let result = match action {
                AccessAction::Refresh | AccessAction::Poll => Ok(()),
                AccessAction::Login => client.cloud_login().await,
                AccessAction::Cancel => client.cloud_cancel().await,
                AccessAction::Logout => client.cloud_logout().await,
            };
            if matches!(action, AccessAction::Cancel | AccessAction::Logout) {
                result.as_ref().map_err(|e| anyhow::anyhow!("{e:#}"))?;
            }
            let mut status = if *action == AccessAction::Poll {
                client.cloud_status().await?
            } else {
                client.cloud_status_for_action().await?
            };
            if result.is_err() && status.error.is_none() {
                status.error = Some("failed".into());
            }
            Ok(CloudAnswer::Access(status))
        }
        CloudOperation::Location(task) => Ok(CloudAnswer::Location(
            client.cloud_session(*task).await?.location,
        )),
        CloudOperation::Vm => Ok(CloudAnswer::Vm(Box::new(client.cloud_vm().await?))),
        CloudOperation::Wake => Ok(CloudAnswer::Vm(Box::new(client.cloud_vm_wake().await?))),
        CloudOperation::Sleep(rev) => Ok(CloudAnswer::Vm(Box::new(
            client.cloud_vm_sleep(*rev).await?,
        ))),
        CloudOperation::Resize(size, rev) => Ok(CloudAnswer::Vm(Box::new(
            client.cloud_vm_resize(*size, *rev).await?,
        ))),
        CloudOperation::Reset(rev) => Ok(CloudAnswer::Vm(Box::new(
            client.cloud_vm_reset(*rev).await?,
        ))),
        CloudOperation::Agent {
            agent,
            action,
            code,
        } => {
            client
                .cloud_vm_agent_sign_in_action(agent, action, code.clone())
                .await?;
            Ok(CloudAnswer::Vm(Box::new(client.cloud_vm().await?)))
        }
        CloudOperation::Screen(task) => {
            Ok(CloudAnswer::Screen(client.cloud_screen(*task).await?.url))
        }
        CloudOperation::Move { task, location } => {
            if *location == ExecutionLocation::Cloud && !client.cloud_status().await?.signed_in {
                anyhow::bail!("Sign in to Cloud first");
            }
            client.move_cloud_session(*task, *location).await?;
            Ok(CloudAnswer::Moved)
        }
        CloudOperation::WaitingResult(task) => Ok(CloudAnswer::Waiting(
            client.cloud_waiting_result(*task).await?,
        )),
        CloudOperation::Resolve { task, run, choice } => Ok(CloudAnswer::Resolved(
            client.resolve_cloud_result(*task, *run, *choice).await?,
        )),
    }
}

pub(super) fn drain(client: &crate::services::backend::Backend, api: &SharedApiState) {
    let requests = std::mem::take(&mut api.inner.lock().unwrap().cloud.pending);
    for request in requests {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = execute(&client, &request.operation)
                .await
                .map_err(|error| format!("{error:#}"));
            let mut inner = api.inner.lock().unwrap();
            inner.cloud.results.push(CloudResult { request, result });
            api.bump_ui_revision(&mut inner);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{execute, AccessAction, CloudAnswer, CloudOperation};
    use ::tokio::io::{AsyncReadExt, AsyncWriteExt};
    use backend_protocol::{CloudResultChoice, ExecutionLocation, RunId, TaskId};

    /// Answers each expected request in order and fails on any other.
    async fn fake(
        exchanges: Vec<(&'static str, &'static str)>,
    ) -> (
        crate::services::backend::Backend,
        ::tokio::task::JoinHandle<()>,
    ) {
        let listener = ::tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = ::tokio::spawn(async move {
            for (expected, body) in exchanges {
                let (mut connection, _) = listener.accept().await.unwrap();
                let mut request = String::new();
                let mut buffer = vec![0; 8192];
                // Read until the head and the body it announces have arrived.
                while !request.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                    let length = head
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|value| value.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    body.len() >= length
                }) {
                    let count = connection.read(&mut buffer).await.unwrap();
                    assert!(count > 0, "connection closed mid-request: {request}");
                    request.push_str(&String::from_utf8_lossy(&buffer[..count]));
                }
                let (line, sent) = expected.split_once('|').unwrap_or((expected, ""));
                assert!(request.starts_with(line), "{request}");
                assert!(request.ends_with(sent), "{request}");
                let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                connection.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let client = crate::services::suites::http_backend(format!("http://{address}"));
        (client, server)
    }

    const TASK: &str = "00000000-0000-0000-0000-000000000001";

    fn task() -> TaskId {
        TASK.parse().unwrap()
    }

    #[::tokio::test]
    async fn vm_actions_use_the_shared_route_and_the_confirmed_revision() {
        let _drivers = crate::services::rt::testing::install_tokio();
        let (client, server) = fake(vec![
            ("GET /rpc/cloud/vm ", "{}"),
            ("POST /rpc/cloud/vm/wake ", "{}"),
            (
                "POST /rpc/cloud/vm/resize |{\"size\":\"large\",\"revision\":17}",
                "{}",
            ),
            (
                "POST /rpc/cloud/vm/agent-sign-in/claude/code |{\"code\":\"example\"}",
                "{}",
            ),
            ("GET /rpc/cloud/vm ", "{}"),
            ("POST /rpc/cloud/vm/sleep |{\"revision\":19}", "{}"),
            ("POST /rpc/cloud/vm/reset |{\"revision\":20}", "{}"),
        ])
        .await;
        for operation in [
            CloudOperation::Vm,
            CloudOperation::Wake,
            CloudOperation::Resize(server_contract::CloudVmSize::Large, 17),
            CloudOperation::Agent {
                agent: "claude".into(),
                action: "code".into(),
                code: Some("example".into()),
            },
            CloudOperation::Sleep(19),
            CloudOperation::Reset(20),
        ] {
            assert!(matches!(
                execute(&client, &operation).await.unwrap(),
                CloudAnswer::Vm(_)
            ));
        }
        server.await.unwrap();
    }

    #[::tokio::test]
    async fn moving_to_cloud_asks_for_a_sign_in_first() {
        let _drivers = crate::services::rt::testing::install_tokio();
        let (client, server) = fake(vec![(
            "GET /rpc/cloud/status ",
            r#"{"configured":true,"signed_in":false,"busy":false}"#,
        )])
        .await;
        let error = execute(
            &client,
            &CloudOperation::Move {
                task: task(),
                location: ExecutionLocation::Cloud,
            },
        )
        .await
        .err()
        .unwrap();
        assert!(format!("{error:#}").contains("Sign in to Cloud first"));
        server.await.unwrap();
    }

    #[::tokio::test]
    async fn a_signed_in_session_moves_to_cloud_and_back() {
        let _drivers = crate::services::rt::testing::install_tokio();
        let (client, server) = fake(vec![
            (
                "GET /rpc/cloud/status ",
                r#"{"configured":true,"signed_in":true,"busy":false}"#,
            ),
            (
                "POST /rpc/cloud/sessions/00000000-0000-0000-0000-000000000001/location |{\"location\":\"cloud\"}",
                r#"{"location":"cloud"}"#,
            ),
            (
                "POST /rpc/cloud/sessions/00000000-0000-0000-0000-000000000001/location |{\"location\":\"computer\"}",
                r#"{"location":"computer"}"#,
            ),
        ])
        .await;
        for location in [ExecutionLocation::Cloud, ExecutionLocation::Computer] {
            assert!(matches!(
                execute(
                    &client,
                    &CloudOperation::Move {
                        task: task(),
                        location
                    }
                )
                .await
                .unwrap(),
                CloudAnswer::Moved
            ));
        }
        server.await.unwrap();
    }

    #[::tokio::test]
    async fn a_waiting_result_is_looked_up_and_resolved_for_its_session() {
        let _drivers = crate::services::rt::testing::install_tokio();
        let run: RunId = "00000000-0000-0000-0000-000000000007".parse().unwrap();
        let (client, server) = fake(vec![
            (
                "GET /rpc/cloud/sessions/00000000-0000-0000-0000-000000000001/waiting-result ",
                r#"{"task_run_id":"00000000-0000-0000-0000-000000000007","task_id":"00000000-0000-0000-0000-000000000001","outcome":"diverged"}"#,
            ),
            (
                "POST /rpc/cloud/sessions/00000000-0000-0000-0000-000000000001/waiting-result/resolution |{\"task_run_id\":\"00000000-0000-0000-0000-000000000007\",\"choice\":\"keep\"}",
                r#"{"outcome":"kept","conflicts":[]}"#,
            ),
        ])
        .await;
        let CloudAnswer::Waiting(Some(waiting)) =
            execute(&client, &CloudOperation::WaitingResult(task()))
                .await
                .unwrap()
        else {
            panic!("waiting result");
        };
        assert_eq!(waiting.task_run_id, run);
        let CloudAnswer::Resolved(resolution) = execute(
            &client,
            &CloudOperation::Resolve {
                task: task(),
                run,
                choice: CloudResultChoice::Keep,
            },
        )
        .await
        .unwrap() else {
            panic!("resolution");
        };
        assert_eq!(resolution.outcome, "kept");
        server.await.unwrap();
    }

    #[::tokio::test]
    async fn passive_poll_respects_beta_but_manual_refresh_can_check_credentials() {
        let _drivers = crate::services::rt::testing::install_tokio();
        let listener = ::tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = ::tokio::spawn(async move {
            for expected in [
                "GET /rpc/cloud/status ",
                "GET /rpc/cloud/status?check_credentials=true ",
            ] {
                let (mut connection, _) = listener.accept().await.unwrap();
                let mut buffer = vec![0; 4096];
                let count = connection.read(&mut buffer).await.unwrap();
                assert!(String::from_utf8_lossy(&buffer[..count]).starts_with(expected));
                let body = r#"{"configured":true,"signed_in":false,"busy":false}"#;
                let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                connection.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let client = crate::services::suites::http_backend(format!("http://{address}"));
        for action in [AccessAction::Poll, AccessAction::Refresh] {
            assert!(matches!(
                execute(&client, &CloudOperation::Access(action))
                    .await
                    .unwrap(),
                CloudAnswer::Access(_)
            ));
        }
        server.await.unwrap();
    }

    #[::tokio::test]
    async fn browser_flow_uses_status_even_after_a_failed_start() {
        let _drivers = crate::services::rt::testing::install_tokio();
        let listener = ::tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = ::tokio::spawn(async move {
            for expected in [
                "POST /rpc/cloud/login ",
                "GET /rpc/cloud/status?check_credentials=true ",
            ] {
                let (mut connection, _) = listener.accept().await.unwrap();
                let mut buffer = vec![0; 4096];
                let count = connection.read(&mut buffer).await.unwrap();
                assert!(String::from_utf8_lossy(&buffer[..count]).starts_with(expected));
                let (status, body) = if expected.starts_with("POST") {
                    ("400 Bad Request", "{\"error\":\"keychain unavailable\"}")
                } else {
                    (
                        "200 OK",
                        "{\"configured\":true,\"signed_in\":false,\"busy\":false,\"error\":null}",
                    )
                };
                let reply = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                connection.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let client = crate::services::suites::http_backend(format!("http://{address}"));
        let CloudAnswer::Access(status) =
            execute(&client, &CloudOperation::Access(AccessAction::Login))
                .await
                .unwrap()
        else {
            panic!("access reply");
        };
        assert_eq!(
            status.error.as_ref().and_then(serde_json::Value::as_str),
            Some("failed")
        );
        assert!(!status.signed_in);
        server.await.unwrap();
    }
}
