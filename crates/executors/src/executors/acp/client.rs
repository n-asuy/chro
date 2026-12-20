//! JSON-RPC client for an ACP agent subprocess.
//!
//! A reader task drains the agent's stdout, mirrors the run's lines into the
//! synthetic log stream (so the normalizer renders them), resolves responses
//! to chro's requests, and answers the permission requests the agent sends.
//!
//! Session updates count only once this run's prompt is out. Before that, an
//! agent may send the history of a session it resumes (Hermes 0.15 replays it
//! on `session/resume` as well as `session/load`); that history is earlier
//! runs' output, and taking it as this turn's would duplicate the
//! conversation and hide a turn that ends without replying.
//!
//! No task may hold the client after the process is gone: the client owns the
//! synthetic-stdout writer, and the container finalizes a run only once that
//! pipe reaches EOF. The reader drops its handle at process EOF and withdraws
//! every permission request still waiting, so their tasks drop theirs too.

use std::{
    collections::HashMap,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use approvals::ApprovalStatus;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout},
    sync::{Mutex, oneshot},
};
use tokio_util::sync::CancellationToken;

use super::{
    AcpError, AcpProfile, Approvals,
    protocol::{
        ElicitationRequest, Inbound, PermissionOption, PermissionRequest, RpcError, SessionUpdate,
        elicitation_cancelled, elicitation_declined, permission_cancelled, permission_selected,
    },
    question_answer_line, session_id_line,
};
use crate::{
    approvals::{ExecutorApprovalService, QuestionStatus},
    executors::claude::QUESTION_TOOL,
    stdout_dup::LogWriter,
};

/// JSON-RPC "method not found".
const METHOD_NOT_FOUND: i64 = -32601;

/// How much of the agent's non-protocol output a run keeps.
const MAX_REPORT_LINES: usize = 40;

/// How much of the turn's reply a run keeps for recognising agent notices.
const MAX_REPLY_HEAD: usize = 512;

type Pending = HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>;

pub struct AcpClient {
    profile: &'static AcpProfile,
    stdin: Mutex<ChildStdin>,
    pending: Mutex<Pending>,
    next_id: AtomicU64,
    log_writer: LogWriter,
    approvals: Option<Arc<dyn ExecutorApprovalService>>,
    auto_approve: bool,
    /// Cancelled when the run is stopped or the process exits: withdraws
    /// every permission request still waiting on a person.
    requests: CancellationToken,
    /// This run's prompt has been sent: session updates are its output.
    prompted: AtomicBool,
    /// The agent replied or ran a tool in this turn.
    replied: AtomicBool,
    /// The start of the turn's reply, where agents put their own notices.
    reply_head: std::sync::Mutex<String>,
    /// Lines the agent wrote to stdout outside the protocol. Hermes reports
    /// some failures this way (an expired provider credential) while the turn
    /// itself ends normally. Unbuffered, they precede the prompt's response.
    report: std::sync::Mutex<Vec<String>>,
}

impl AcpClient {
    pub fn new(
        profile: &'static AcpProfile,
        stdin: ChildStdin,
        log_writer: LogWriter,
        approvals: Approvals,
        cancel: &CancellationToken,
    ) -> Arc<Self> {
        Arc::new(Self {
            profile,
            stdin: Mutex::new(stdin),
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            log_writer,
            approvals: approvals.service,
            auto_approve: approvals.auto_approve,
            requests: cancel.child_token(),
            prompted: AtomicBool::new(false),
            replied: AtomicBool::new(false),
            reply_head: std::sync::Mutex::new(String::new()),
            report: std::sync::Mutex::new(Vec::new()),
        })
    }

    pub fn profile(&self) -> &'static AcpProfile {
        self.profile
    }

    /// Drain the agent's stdout until EOF.
    pub fn spawn_reader(self: &Arc<Self>, stdout: ChildStdout) {
        let client = self.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        let line = line.trim_end_matches('\r');
                        if line.is_empty() {
                            continue;
                        }
                        client.route(line).await;
                    }
                    Ok(None) => break,
                    Err(err) => {
                        tracing::warn!("error reading {} stdout: {err}", client.profile.name);
                        break;
                    }
                }
            }
            client.requests.cancel();
            let exited = format!("{} exited", client.profile.name);
            client.fail_pending(&exited).await;
        });
    }

    async fn route(self: &Arc<Self>, line: &str) {
        let inbound = Inbound::parse(line);
        if let Some(Inbound::Notification { method, .. }) = &inbound
            && method == "session/update"
            && !self.prompted.load(Ordering::Acquire)
        {
            return;
        }
        self.log_raw(line).await;
        match inbound {
            Some(Inbound::Response { id, outcome }) => {
                if let Some(sender) = self.pending.lock().await.remove(&id) {
                    let _ = sender.send(outcome);
                }
            }
            Some(Inbound::Request { id, method, params }) => {
                // Answered out of band: a permission can wait on a person, and
                // the reader must keep draining meanwhile.
                let client = self.clone();
                tokio::spawn(async move { client.answer(id, &method, params).await });
            }
            Some(Inbound::Notification { method, params }) if method == "session/update" => {
                match SessionUpdate::from_params(&params) {
                    Some(SessionUpdate::AgentMessageChunk { content }) => {
                        let text = content.text().unwrap_or_default();
                        let mut head = self.reply_head.lock().unwrap();
                        if head.len() < MAX_REPLY_HEAD {
                            head.push_str(text);
                        }
                        if !text.trim().is_empty() {
                            self.replied.store(true, Ordering::Relaxed);
                        }
                    }
                    Some(SessionUpdate::ToolCall(_)) => self.replied.store(true, Ordering::Relaxed),
                    _ => {}
                }
            }
            Some(Inbound::Notification { .. }) => {}
            None => {
                let mut report = self.report.lock().unwrap();
                if report.len() < MAX_REPORT_LINES {
                    report.push(line.to_string());
                }
            }
        }
    }

    /// For a turn that ended without a reply or a tool call: what the agent
    /// printed outside the protocol. `None` when the turn replied or the
    /// agent printed nothing.
    pub fn unreplied_report(&self) -> Option<String> {
        if self.replied.load(Ordering::Relaxed) {
            return None;
        }
        let report = self.report.lock().unwrap().join("\n");
        let report = report.trim();
        (!report.is_empty()).then(|| report.to_string())
    }

    /// The start of the turn's reply.
    pub fn reply_head(&self) -> String {
        self.reply_head.lock().unwrap().clone()
    }

    /// The failure a protocol error on `method` stands for.
    pub fn failure(&self, method: &str, error: &RpcError) -> AcpError {
        (self.profile.classify_error)(self, error)
            .unwrap_or_else(|| AcpError::other(format!("{method} failed: {}", error.describe())))
    }

    async fn answer(&self, id: Value, method: &str, params: Value) {
        let message = match method {
            "session/request_permission" => {
                let result = match serde_json::from_value::<PermissionRequest>(params) {
                    Ok(request) => self.decide(&request).await,
                    Err(err) => {
                        tracing::warn!(
                            "unreadable {} permission request: {err}",
                            self.profile.name
                        );
                        permission_cancelled()
                    }
                };
                json!({ "jsonrpc": "2.0", "id": id, "result": result })
            }
            "elicitation/create" if self.profile.form_elicitation => {
                match serde_json::from_value::<ElicitationRequest>(params) {
                    Ok(request) if request.is_form() => {
                        let result = self.elicit_person(&request).await;
                        json!({ "jsonrpc": "2.0", "id": id, "result": result })
                    }
                    Ok(_) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": METHOD_NOT_FOUND, "message": format!("{method} mode is not supported") },
                    }),
                    Err(err) => {
                        tracing::warn!(
                            "unreadable {} elicitation request: {err}",
                            self.profile.name
                        );
                        json!({ "jsonrpc": "2.0", "id": id, "result": elicitation_cancelled() })
                    }
                }
            }
            // chro advertises no file system or terminal support.
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": METHOD_NOT_FOUND, "message": format!("{method} is not supported") },
            }),
        };
        if let Err(err) = self.send(&message).await {
            tracing::warn!("failed to answer {} {method}: {err}", self.profile.name);
        }
    }

    /// The `result` for one permission request.
    async fn decide(&self, request: &PermissionRequest) -> Value {
        let chosen = if (self.profile.asks_person)(request) {
            self.ask_person(request).await
        } else if self.auto_approve {
            request.allow_option()
        } else {
            self.ask_tool_approval(request).await
        };
        match chosen {
            Some(option) => permission_selected(&option.option_id),
            None => permission_cancelled(),
        }
    }

    async fn ask_person<'r>(&self, request: &'r PermissionRequest) -> Option<&'r PermissionOption> {
        let Some(service) = self.approvals.as_ref() else {
            return request.reject_option();
        };
        let question = request.question();
        let approval_id = match service
            .create_question_approval(QUESTION_TOOL, request.question_input(self.profile.name))
            .await
        {
            Ok(id) => id,
            Err(err) => {
                tracing::error!("{} question approval failed: {err}", self.profile.name);
                return request.reject_option();
            }
        };
        match service
            .wait_question_answer(&approval_id, self.requests.clone())
            .await
        {
            Ok(QuestionStatus::Answered { answers }) => {
                request.option_for_answer(answers.get(&question).map(String::as_str))
            }
            Ok(QuestionStatus::Resolved { approved: true }) => request.allow_option(),
            Ok(QuestionStatus::Resolved { approved: false } | QuestionStatus::TimedOut) => {
                request.reject_option()
            }
            // Withdrawn (the run stopped): tell the agent nothing was chosen.
            Err(_) => None,
        }
    }

    async fn elicit_person(&self, request: &ElicitationRequest) -> Value {
        let Some(service) = self.approvals.as_ref() else {
            return elicitation_declined();
        };
        let Some(question_input) = request.question_input(self.profile.name) else {
            return elicitation_declined();
        };
        let approval_id = match service
            .create_question_approval(QUESTION_TOOL, question_input)
            .await
        {
            Ok(id) => id,
            Err(err) => {
                tracing::error!("{} elicitation approval failed: {err}", self.profile.name);
                return elicitation_declined();
            }
        };
        let (response, marker) = match service
            .wait_question_answer(&approval_id, self.requests.clone())
            .await
        {
            Ok(QuestionStatus::Answered { answers }) => {
                let response = request.response_for_answers(&answers);
                let marker = if response.get("action").and_then(Value::as_str) == Some("accept") {
                    json!({ "answers": answers })
                } else {
                    json!({ "skipped": true })
                };
                (response, Some(marker))
            }
            Ok(QuestionStatus::Resolved { approved: true }) => (elicitation_declined(), None),
            Ok(QuestionStatus::Resolved { approved: false }) => {
                (elicitation_declined(), Some(json!({ "skipped": true })))
            }
            Ok(QuestionStatus::TimedOut) => {
                (elicitation_declined(), Some(json!({ "timed_out": true })))
            }
            // Withdrawn (the run stopped): tell the agent the prompt was cancelled.
            Err(_) => (elicitation_cancelled(), None),
        };
        if let (Some(tool_call_id), Some(marker)) = (request.tool_call_id.as_deref(), marker) {
            self.log_raw(&question_answer_line(tool_call_id, marker))
                .await;
        }
        response
    }

    async fn ask_tool_approval<'r>(
        &self,
        request: &'r PermissionRequest,
    ) -> Option<&'r PermissionOption> {
        let Some(service) = self.approvals.as_ref() else {
            return request.reject_option();
        };
        let tool = request
            .tool_call
            .title
            .clone()
            .or_else(|| request.tool_call.name.clone())
            .unwrap_or_else(|| self.profile.name.to_string());
        let approval_id = match service.create_tool_approval(&tool).await {
            Ok(id) => id,
            Err(err) => {
                tracing::error!("{} tool approval failed: {err}", self.profile.name);
                return request.reject_option();
            }
        };
        match service
            .wait_tool_approval(&approval_id, self.requests.clone())
            .await
        {
            Ok(ApprovalStatus::Approved) => request.allow_option(),
            Ok(_) => request.reject_option(),
            Err(_) => None,
        }
    }

    async fn send(&self, message: &Value) -> io::Result<()> {
        let mut raw = serde_json::to_string(message).map_err(io::Error::other)?;
        raw.push('\n');
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(raw.as_bytes()).await?;
        stdin.flush().await
    }

    /// Send a request and await its result.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        if let Err(err) = self.send(&message).await {
            self.pending.lock().await.remove(&id);
            return Err(local_error(format!("{method}: {err}")));
        }
        rx.await.unwrap_or_else(|_| {
            Err(local_error(format!(
                "{method}: {} exited",
                self.profile.name
            )))
        })
    }

    /// Send this run's prompt. Session updates from here on are the turn's.
    pub async fn prompt(&self, params: Value) -> Result<Value, RpcError> {
        self.prompted.store(true, Ordering::Release);
        self.request("session/prompt", params).await
    }

    pub async fn notify(&self, method: &str, params: Value) -> io::Result<()> {
        self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }))
            .await
    }

    async fn fail_pending(&self, reason: &str) {
        for (_, sender) in self.pending.lock().await.drain() {
            let _ = sender.send(Err(local_error(reason.to_string())));
        }
    }

    pub async fn log_raw(&self, line: &str) {
        let _ = self.log_writer.log_raw(line).await;
    }

    pub async fn log_error(&self, error: &AcpError) {
        self.log_raw(&error.line(self.profile)).await;
    }

    pub async fn log_session_id(&self, session_id: &str) {
        self.log_raw(&session_id_line(self.profile, session_id))
            .await;
    }
}

fn local_error(message: String) -> RpcError {
    RpcError {
        code: 0,
        message,
        data: None,
    }
}
