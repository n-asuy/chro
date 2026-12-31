//! Holding the machine still so it can be stopped or captured safely.
//!
//! A stop that lands mid-write loses whatever the agent was in the middle of
//! doing. Quiescing asks the server to finish what it has, stop taking new
//! work, and flush, and only then reports that the machine is safe to stop.

use serde::{Deserialize, Serialize};
use server_contract::{QuiesceAcknowledgement, ResumeAcknowledgement};

use crate::{QuiesceState, Quiesced};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QuiesceOutcome {
    /// Nothing is running and writes have settled.
    Settled,
    /// Work is still finishing. The caller should ask again rather than stop
    /// the machine now.
    Busy { running_runs: u32 },
    /// The server could not be reached, so nothing could be settled. Stopping
    /// now risks losing whatever it was doing.
    ServerUnreachable,
    /// The server answered without a valid settlement acknowledgement.
    Unknown,
}

impl From<QuiesceAcknowledgement> for QuiesceOutcome {
    fn from(ack: QuiesceAcknowledgement) -> Self {
        let running_runs = ack.running_runs;
        if running_runs == 0 && ack.active_connections == 0 && ack.active_sign_ins == 0 {
            Self::Settled
        } else {
            Self::Busy { running_runs }
        }
    }
}

impl QuiesceOutcome {
    /// Whether the machine can be stopped without losing work.
    pub fn safe_to_stop(&self) -> bool {
        matches!(self, Self::Settled)
    }
}

pub struct QuiesceRequest {
    base_url: String,
    client: reqwest::Client,
    token: Option<String>,
}

impl QuiesceRequest {
    pub fn new(base_url: String) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .expect("HTTP client configuration is valid"),
            token: std::env::var("CHRO_API_TOKEN")
                .ok()
                .map(|token| token.trim().to_string())
                .filter(|token| !token.is_empty()),
        }
    }

    fn post(&self, path: &str) -> reqwest::RequestBuilder {
        let request = self.client.post(format!("{}{path}", self.base_url));
        match &self.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }

    /// Asks the server to stop taking work and flush what it has.
    pub async fn run(&self, quiesced: &Quiesced) -> QuiesceOutcome {
        let _operation = quiesced.operation().await;
        quiesced.set(QuiesceState::Requested);
        let outcome = match self.post("/rpc/quiesce").send().await {
            Ok(response) if response.status().is_success() => {
                match response.json::<QuiesceAcknowledgement>().await {
                    Ok(ack) => ack.into(),
                    Err(_) => QuiesceOutcome::Unknown,
                }
            }
            _ => QuiesceOutcome::ServerUnreachable,
        };
        quiesced.set(match &outcome {
            QuiesceOutcome::Settled => QuiesceState::Settled,
            QuiesceOutcome::Busy { running_runs } => QuiesceState::Busy {
                running_runs: *running_runs,
            },
            QuiesceOutcome::Unknown | QuiesceOutcome::ServerUnreachable => QuiesceState::Unknown,
        });
        outcome
    }

    /// Lets the machine take work again after a stop was abandoned.
    pub async fn resume(&self, quiesced: &Quiesced) -> bool {
        let _operation = quiesced.operation().await;
        quiesced.set(QuiesceState::Unknown);
        let acknowledged = match self.post("/rpc/resume").send().await {
            Ok(response) if response.status().is_success() => response
                .json::<ResumeAcknowledgement>()
                .await
                .is_ok_and(|ack| ack.accepting_turns),
            _ => false,
        };
        if acknowledged {
            quiesced.set(QuiesceState::Running);
        }
        acknowledged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn malformed_acknowledgements_are_never_safe_to_stop() {
        use axum::{Router, routing::post};
        for body in [
            "",
            "{}",
            "not json",
            r#"{"running_runs":"invalid"}"#,
            r#"{"running_runs":0}"#,
            r#"{"running_runs":0,"generation":1,"active_connections":null}"#,
            r#"{"running_runs":0,"generation":1,"active_sign_ins":-1}"#,
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                axum::serve(
                    listener,
                    Router::new().route("/rpc/quiesce", post(move || async move { body })),
                )
                .await
                .unwrap();
            });
            let request = QuiesceRequest::new(format!("http://{address}"));
            let held = Quiesced::new();
            let outcome = request.run(&held).await;
            assert_eq!(outcome, QuiesceOutcome::Unknown, "body: {body}");
            assert!(!outcome.safe_to_stop(), "body: {body}");
            assert_eq!(held.state(), QuiesceState::Unknown);
            server.abort();
        }
    }

    #[tokio::test]
    async fn connections_and_sign_ins_each_prevent_settlement() {
        use axum::{Json, Router, routing::post};
        let held = Quiesced::new();
        for (connections, sign_ins) in [(1, 0), (0, 1), (u32::MAX, 1), (0, 0)] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let app = Router::new().route(
                    "/rpc/quiesce",
                    post(move || async move {
                        Json(serde_json::json!({
                            "running_runs": 0, "generation": 7,
                            "active_connections": connections, "active_sign_ins": sign_ins
                        }))
                    }),
                );
                axum::serve(listener, app).await.unwrap();
            });
            let outcome = QuiesceRequest::new(format!("http://{address}"))
                .run(&held)
                .await;
            server.abort();
            if connections == 0 && sign_ins == 0 {
                assert!(outcome.safe_to_stop());
                assert_eq!(held.state(), QuiesceState::Settled);
            } else {
                assert!(!outcome.safe_to_stop());
                assert_eq!(outcome, QuiesceOutcome::Busy { running_runs: 0 });
                assert_eq!(held.state(), QuiesceState::Busy { running_runs: 0 });
            }
        }
    }

    #[tokio::test]
    async fn only_decoded_acknowledgements_establish_busy_or_settled() {
        use axum::{Json, Router, routing::post};
        for running in [0_u32, 3] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                axum::serve(
                    listener,
                    Router::new().route(
                        "/rpc/quiesce",
                        post(move || async move {
                            Json(serde_json::json!({"running_runs":running,"generation":1}))
                        }),
                    ),
                )
                .await
                .unwrap();
            });
            let held = Quiesced::new();
            let outcome = QuiesceRequest::new(format!("http://{address}"))
                .run(&held)
                .await;
            assert_eq!(outcome.safe_to_stop(), running == 0);
            assert_eq!(
                held.state(),
                if running == 0 {
                    QuiesceState::Settled
                } else {
                    QuiesceState::Busy {
                        running_runs: running,
                    }
                }
            );
            server.abort();
        }
    }

    #[tokio::test]
    async fn resume_requires_a_decoded_open_admission_acknowledgement() {
        use axum::{Router, routing::post};
        for (body, expected) in [
            ("", false),
            ("{}", false),
            (r#"{"accepting_turns":false,"generation":2}"#, false),
            (r#"{"accepting_turns":true,"generation":2}"#, true),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                axum::serve(
                    listener,
                    Router::new().route("/rpc/resume", post(move || async move { body })),
                )
                .await
                .unwrap();
            });
            let held = Quiesced::new();
            held.set(QuiesceState::Settled);
            assert_eq!(
                QuiesceRequest::new(format!("http://{address}"))
                    .resume(&held)
                    .await,
                expected
            );
            assert_eq!(
                held.state(),
                if expected {
                    QuiesceState::Running
                } else {
                    QuiesceState::Unknown
                }
            );
            server.abort();
        }
    }

    #[test]
    fn only_a_settled_machine_is_safe_to_stop() {
        assert!(QuiesceOutcome::Settled.safe_to_stop());
        assert!(!QuiesceOutcome::Busy { running_runs: 1 }.safe_to_stop());
        // An unreachable server has not settled anything, so stopping would
        // risk losing work in flight.
        assert!(!QuiesceOutcome::ServerUnreachable.safe_to_stop());
    }

    #[tokio::test]
    async fn failed_requests_report_unknown_instead_of_settled() {
        let request = QuiesceRequest::new("http://127.0.0.1:1".into());
        let quiesced = Quiesced::new();

        let outcome = request.run(&quiesced).await;

        assert_eq!(outcome, QuiesceOutcome::ServerUnreachable);
        // The request is not evidence that the server stopped writing.
        assert_eq!(quiesced.state(), QuiesceState::Unknown);
    }

    #[tokio::test]
    async fn failed_resume_does_not_claim_the_server_is_running() {
        let request = QuiesceRequest::new("http://127.0.0.1:1".into());
        let quiesced = Quiesced::new();
        quiesced.set(QuiesceState::Settled);

        request.resume(&quiesced).await;

        assert_eq!(quiesced.state(), QuiesceState::Unknown);
    }
}
