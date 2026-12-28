//! Queued remote host operations share the backend supervisor's client. An
//! added or edited key travels inside its request only until it is sent.
use super::*;
use backend_protocol::{
    AddRemoteHostRequest, RemoteHostDetails, RemoteHostId, RemoteHostProbe, RemoteTurnConnection,
    SshHostCandidate, UpdateRemoteHostRequest,
};

#[derive(Clone, Debug)]
pub enum RemoteHostOperation {
    List,
    /// The `~/.ssh/config` aliases no SSH host uses yet.
    SshCandidates,
    Add(AddRemoteHostRequest),
    Update(RemoteHostId, UpdateRemoteHostRequest),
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
    Hosts(Vec<RemoteHostDetails>),
    SshCandidates(Vec<SshHostCandidate>),
    Saved(RemoteHostDetails),
    Removed,
    Probe(RemoteHostProbe),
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

    /// The requests queued for the backend, taken before they are sent.
    #[cfg(test)]
    pub fn take_remote_host_requests(&self) -> Vec<RemoteHostRequest> {
        std::mem::take(&mut self.inner.lock().unwrap().remote_hosts.pending)
    }
}

async fn execute(
    client: &crate::services::backend::Backend,
    operation: &RemoteHostOperation,
) -> anyhow::Result<RemoteHostAnswer> {
    Ok(match operation {
        RemoteHostOperation::List => RemoteHostAnswer::Hosts(client.remote_host_details().await?),
        RemoteHostOperation::SshCandidates => {
            RemoteHostAnswer::SshCandidates(client.ssh_host_candidates().await?)
        }
        RemoteHostOperation::Add(request) => {
            RemoteHostAnswer::Saved(client.register_remote_host(request).await?)
        }
        RemoteHostOperation::Update(id, request) => {
            RemoteHostAnswer::Saved(client.configure_remote_host(*id, request).await?)
        }
        RemoteHostOperation::Remove(id) => {
            client.remove_remote_host(*id).await?;
            RemoteHostAnswer::Removed
        }
        RemoteHostOperation::Check(id) => {
            RemoteHostAnswer::Probe(client.probe_remote_host(*id).await?)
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
    async fn ssh_candidates_hosts_and_probes_read_their_routes() {
        let _drivers = crate::services::rt::testing::install_tokio();
        let id = "00000000-0000-0000-0000-000000000009";
        let (client, server) = fake(vec![
            (
                "GET /rpc/remote-hosts?source=ssh_config ",
                200,
                r#"[{"alias":"spark"},{"alias":"alice-work"}]"#,
            ),
            (
                "GET /rpc/remote-hosts ",
                200,
                r#"[{"id":"00000000-0000-0000-0000-000000000009","name":"spark","base_url":"spark","protocol":"ssh","enabled":true,"status":"connected","agent":"claude","remote_dir":"~/work","environment":{"os":"Linux","arch":"aarch64","git":true,"claude":true,"codex":false,"python3":true}}]"#,
            ),
            (
                "POST /rpc/remote-hosts/00000000-0000-0000-0000-000000000009/check ",
                200,
                r#"{"status":"connected","environment":{"os":"Linux","arch":"aarch64","git":true,"claude":true,"codex":false,"python3":true}}"#,
            ),
        ])
        .await;
        let RemoteHostAnswer::SshCandidates(candidates) =
            execute(&client, &RemoteHostOperation::SshCandidates)
                .await
                .unwrap()
        else {
            panic!("candidates");
        };
        assert_eq!(
            candidates
                .iter()
                .map(|candidate| candidate.alias.as_str())
                .collect::<Vec<_>>(),
            ["spark", "alice-work"]
        );
        let RemoteHostAnswer::Hosts(hosts) =
            execute(&client, &RemoteHostOperation::List).await.unwrap()
        else {
            panic!("hosts");
        };
        assert_eq!(
            hosts[0].host.protocol,
            backend_protocol::RemoteHostProtocol::Ssh
        );
        let ssh = hosts[0].ssh.as_ref().unwrap();
        assert_eq!(ssh.agent, backend_protocol::SshAgent::Claude);
        assert_eq!(ssh.remote_dir.as_deref(), Some("~/work"));
        assert_eq!(hosts[0].environment.as_ref().unwrap().os, "Linux");
        let RemoteHostAnswer::Probe(probe) =
            execute(&client, &RemoteHostOperation::Check(id.parse().unwrap()))
                .await
                .unwrap()
        else {
            panic!("probe");
        };
        assert_eq!(probe.status, backend_protocol::RemoteHostStatus::Connected);
        assert_eq!(probe.environment.unwrap().arch, "aarch64");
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
            &RemoteHostOperation::Add(backend_protocol::AddRemoteHostRequest {
                host: backend_protocol::AddRemoteHost {
                    name: "build-01".into(),
                    base_url: "http://127.0.0.1:9".into(),
                    key: "fixture-key".into(),
                },
                protocol: backend_protocol::RemoteHostProtocol::HermesApi,
                ssh: Default::default(),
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
