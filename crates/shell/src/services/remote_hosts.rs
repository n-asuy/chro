//! Queued remote host operations share the backend supervisor's client. An
//! added or edited key travels inside its request only until it is sent.
use super::*;
use backend_protocol::{
    AddRemoteHost, RemoteHost, RemoteHostId, RemoteHostStatus, RemoteTurnConnection,
    UpdateRemoteHost,
};

#[derive(Clone, Debug)]
pub enum RemoteHostOperation {
    List,
    Add(AddRemoteHost),
    Update(RemoteHostId, UpdateRemoteHost),
    Remove(RemoteHostId),
    Check(RemoteHostId),
    /// Whether a running turn on a host still has the host's event stream.
    Turn(TaskId, RunId),
    /// The composer's 再接続: the turn polls its host now.
    Reconnect(TaskId, RunId),
}

#[derive(Clone, Debug)]
pub struct RemoteHostRequest {
    pub revision: u64,
    pub operation: RemoteHostOperation,
}

pub enum RemoteHostAnswer {
    Hosts(Vec<RemoteHost>),
    Saved(RemoteHost),
    Removed,
    Status(RemoteHostStatus),
    Turn(Option<RemoteTurnConnection>),
    Reconnected,
}

pub struct RemoteHostResult {
    pub request: RemoteHostRequest,
    pub result: Result<RemoteHostAnswer, String>,
}

#[derive(Default)]
pub(super) struct RemoteHostBridge {
    pending: Vec<RemoteHostRequest>,
    results: Vec<RemoteHostResult>,
}

impl SharedApiState {
    pub fn request_remote_host(&self, request: RemoteHostRequest) {
        self.inner
            .lock()
            .unwrap()
            .remote_hosts
            .pending
            .push(request);
    }

    pub fn take_remote_host_results(&self) -> Vec<RemoteHostResult> {
        std::mem::take(&mut self.inner.lock().unwrap().remote_hosts.results)
    }
}

async fn execute(
    client: &crate::services::backend::Backend,
    operation: &RemoteHostOperation,
) -> anyhow::Result<RemoteHostAnswer> {
    Ok(match operation {
        RemoteHostOperation::List => RemoteHostAnswer::Hosts(client.remote_hosts().await?),
        RemoteHostOperation::Add(host) => {
            RemoteHostAnswer::Saved(client.add_remote_host(host).await?)
        }
        RemoteHostOperation::Update(id, update) => {
            RemoteHostAnswer::Saved(client.update_remote_host(*id, update).await?)
        }
        RemoteHostOperation::Remove(id) => {
            client.remove_remote_host(*id).await?;
            RemoteHostAnswer::Removed
        }
        RemoteHostOperation::Check(id) => {
            RemoteHostAnswer::Status(client.check_remote_host(*id).await?)
        }
        RemoteHostOperation::Turn(_, run) => {
            RemoteHostAnswer::Turn(client.remote_turn_connection(*run).await?)
        }
        RemoteHostOperation::Reconnect(_, run) => {
            // A turn that already ended has nothing to reconnect; the next
            // connection answer says so.
            client.reconnect_remote_turn(*run).await?;
            RemoteHostAnswer::Reconnected
        }
    })
}

pub(super) fn drain(client: &crate::services::backend::Backend, api: &SharedApiState) {
    let requests = std::mem::take(&mut api.inner.lock().unwrap().remote_hosts.pending);
    for request in requests {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = execute(&client, &request.operation)
                .await
                .map_err(|error| format!("{error:#}"));
            let mut inner = api.inner.lock().unwrap();
            inner
                .remote_hosts
                .results
                .push(RemoteHostResult { request, result });
            api.bump_ui_revision(&mut inner);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{execute, RemoteHostAnswer, RemoteHostOperation};
    use ::tokio::io::{AsyncReadExt, AsyncWriteExt};
    use backend_protocol::{RunId, TaskId};

    /// Answers each request in order with the given status and body.
    async fn fake(
        replies: Vec<(&'static str, u16, &'static str)>,
    ) -> (
        crate::services::backend::Backend,
        ::tokio::task::JoinHandle<()>,
    ) {
        let listener = ::tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = ::tokio::spawn(async move {
            for (expected, status, body) in replies {
                let (mut connection, _) = listener.accept().await.unwrap();
                let mut buffer = vec![0; 8192];
                let count = connection.read(&mut buffer).await.unwrap();
                let request = String::from_utf8_lossy(&buffer[..count]).into_owned();
                assert!(request.starts_with(expected), "{request}");
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                connection.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let client = crate::services::suites::http_backend(format!("http://{address}"));
        (client, server)
    }

    #[::tokio::test]
    async fn a_turn_that_ended_reads_as_no_connection_and_reconnect_is_harmless() {
        let _drivers = crate::services::rt::testing::install_tokio();
        let run: RunId = "00000000-0000-0000-0000-000000000007".parse().unwrap();
        let task: TaskId = "00000000-0000-0000-0000-000000000001".parse().unwrap();
        let (client, server) = fake(vec![
            (
                "GET /rpc/remote-hosts/turns/00000000-0000-0000-0000-000000000007 ",
                200,
                r#"{"connected":false,"disconnected_since":"2026-12-05T00:00:00Z"}"#,
            ),
            (
                "POST /rpc/remote-hosts/turns/00000000-0000-0000-0000-000000000007/reconnect ",
                204,
                "",
            ),
            (
                "GET /rpc/remote-hosts/turns/00000000-0000-0000-0000-000000000007 ",
                404,
                r#"{"error":"not found"}"#,
            ),
            (
                "POST /rpc/remote-hosts/turns/00000000-0000-0000-0000-000000000007/reconnect ",
                404,
                "",
            ),
        ])
        .await;
        let RemoteHostAnswer::Turn(Some(connection)) =
            execute(&client, &RemoteHostOperation::Turn(task, run))
                .await
                .unwrap()
        else {
            panic!("connection");
        };
        assert!(!connection.connected);
        assert!(matches!(
            execute(&client, &RemoteHostOperation::Reconnect(task, run))
                .await
                .unwrap(),
            RemoteHostAnswer::Reconnected
        ));
        assert!(matches!(
            execute(&client, &RemoteHostOperation::Turn(task, run))
                .await
                .unwrap(),
            RemoteHostAnswer::Turn(None)
        ));
        assert!(matches!(
            execute(&client, &RemoteHostOperation::Reconnect(task, run))
                .await
                .unwrap(),
            RemoteHostAnswer::Reconnected
        ));
        server.await.unwrap();
    }

    #[::tokio::test]
    async fn a_refused_key_reports_the_servers_reason() {
        let _drivers = crate::services::rt::testing::install_tokio();
        let (client, server) = fake(vec![(
            "POST /rpc/remote-hosts ",
            400,
            r#"{"error":"the host refused the API key"}"#,
        )])
        .await;
        let error = execute(
            &client,
            &RemoteHostOperation::Add(backend_protocol::AddRemoteHost {
                name: "build-01".into(),
                base_url: "http://127.0.0.1:9".into(),
                key: "fixture-key".into(),
            }),
        )
        .await
        .err()
        .unwrap();
        let text = format!("{error:#}");
        assert!(text.contains("the host refused the API key"), "{text}");
        assert!(!text.contains("fixture-key"));
        server.await.unwrap();
    }
}
