//! Codex has two input paths. RPC questions have a request id and expect
//! structured answers. A message with questions has no request to reply to:
//! the answer is user input for that same, still running turn.
use std::collections::HashSet;

use codex_app_server_protocol::{
    ToolRequestUserInputAnswer, ToolRequestUserInputOption, ToolRequestUserInputParams,
    ToolRequestUserInputQuestion, ToolRequestUserInputResponse,
};
use serde_json::json;

use super::*;

pub(super) struct QuestionSession {
    cancel: CancellationToken,
    seen: Mutex<HashSet<(String, String)>>,
    requests: Mutex<HashMap<RequestId, CancellationToken>>,
}

impl QuestionSession {
    pub(super) fn new(cancel: &CancellationToken) -> Self {
        Self {
            cancel: cancel.child_token(),
            seen: Mutex::new(HashSet::new()),
            requests: Mutex::new(HashMap::new()),
        }
    }

    pub(super) fn close(&self) {
        self.cancel.cancel();
    }
}

impl Drop for QuestionSession {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Deserialize)]
struct AsyncQuestion {
    title: String,
    options: Option<Vec<String>>,
}

impl AppServerClient {
    pub(super) async fn handle_input_notification(
        &self,
        peer: &JsonRpcPeer,
        notification: &JSONRPCNotification,
        thread: &str,
    ) {
        let Some(params) = notification.params.as_ref() else {
            return;
        };
        if notification.method == "serverRequest/resolved" {
            if let Some(id) = params.get("requestId").cloned()
                && let Ok(id) = serde_json::from_value::<RequestId>(id)
                && let Some(token) = self.questions.requests.lock().await.remove(&id)
            {
                token.cancel();
            }
            return;
        }
        if notification.method != "item/completed"
            || params.pointer("/item/type").and_then(Value::as_str) != Some("agentMessage")
        {
            return;
        }
        let (Some(turn), Some(item), Some(questions)) = (
            params["turnId"].as_str(),
            params["item"]["id"].as_str(),
            params["item"]["questions"].as_array(),
        ) else {
            return;
        };
        let Ok(questions) = questions
            .iter()
            .map(|q| serde_json::from_value::<AsyncQuestion>(q.clone()))
            .collect::<Result<Vec<_>, _>>()
        else {
            return;
        };
        let input = ToolRequestUserInputParams {
            thread_id: thread.to_owned(),
            turn_id: turn.to_owned(),
            item_id: item.to_owned(),
            questions: questions
                .into_iter()
                .enumerate()
                .map(|(i, q)| ToolRequestUserInputQuestion {
                    id: i.to_string(),
                    header: String::new(),
                    question: q.title,
                    is_other: true,
                    is_secret: false,
                    options: q.options.map(|options| {
                        options
                            .into_iter()
                            .map(|label| ToolRequestUserInputOption {
                                label,
                                description: String::new(),
                            })
                            .collect()
                    }),
                })
                .collect(),
        };
        self.present_questions(peer, None, input).await;
    }

    pub(super) async fn handle_input_request(
        &self,
        peer: &JsonRpcPeer,
        id: RequestId,
        input: ToolRequestUserInputParams,
    ) -> Result<(), ExecutorError> {
        let root = self.conversation_id.lock().await.clone();
        if root.as_deref() == Some(input.thread_id.as_str())
            && self.present_questions(peer, Some(id.clone()), input).await
        {
            return Ok(());
        }
        send_server_response(peer, id, json!({"answers": {}})).await
    }

    async fn present_questions(
        &self,
        peer: &JsonRpcPeer,
        request_id: Option<RequestId>,
        mut input: ToolRequestUserInputParams,
    ) -> bool {
        let Some(approvals) = self.approvals.clone() else {
            return false;
        };
        // The panel stores plain text. Never ask it to collect secrets or
        // infer an answer from the executor's command approval policy.
        let mut ids = HashSet::new();
        if input.questions.is_empty()
            || input.turn_id.is_empty()
            || input.item_id.is_empty()
            || self.questions.cancel.is_cancelled()
            || input.questions.iter().any(|q| {
                q.is_secret || q.question.trim().is_empty() || q.id.is_empty() || !ids.insert(&q.id)
            })
        {
            return false;
        }
        if !self
            .questions
            .seen
            .lock()
            .await
            .insert((input.turn_id.clone(), input.item_id.clone()))
        {
            return false;
        }
        // Chro keys answers by the displayed text. Preserve repeated titles
        // as independent choices even when their Codex ids differ.
        let mut titles = HashSet::new();
        for q in &mut input.questions {
            let title = q.question.clone();
            let mut n = 1;
            while !titles.insert(q.question.clone()) {
                n += 1;
                q.question = format!("{title} ({n})");
            }
        }
        // Register before processing a possible turn/completed. Only the
        // human wait runs in the background so the RPC reader stays live.
        let Ok(approval) = approvals
            .create_question_approval("AskUserQuestion", json!({"questions": input.questions}))
            .await
        else {
            tracing::warn!("could not present Codex questions");
            return false;
        };
        let cancel = self.questions.cancel.child_token();
        if let Some(id) = &request_id {
            self.questions
                .requests
                .lock()
                .await
                .insert(id.clone(), cancel.clone());
        }
        let peer = peer.clone();
        tokio::spawn(async move {
            let reply = approvals
                .wait_question_answer(&approval, cancel.clone())
                .await;
            if cancel.is_cancelled() {
                return;
            }
            let answers = match reply {
                Ok(QuestionStatus::Answered { answers }) => answers,
                _ => HashMap::new(),
            };
            if let Some(id) = request_id {
                let answers = input
                    .questions
                    .into_iter()
                    .filter_map(|q| {
                        let answer = answers.get(&q.question).filter(|a| !a.trim().is_empty())?;
                        Some((
                            q.id,
                            ToolRequestUserInputAnswer {
                                answers: vec![answer.clone()],
                            },
                        ))
                    })
                    .collect();
                if send_server_response(&peer, id, ToolRequestUserInputResponse { answers })
                    .await
                    .is_err()
                {
                    tracing::warn!("failed to send Codex question response");
                }
            } else {
                let replies: Vec<_> = input
                    .questions
                    .iter()
                    .filter_map(|q| {
                        let answer = answers.get(&q.question).filter(|a| !a.trim().is_empty())?;
                        Some(json!({"question":q.question,"answer":answer}))
                    })
                    .collect();
                if replies.is_empty() {
                    return;
                }
                let id = peer.next_request_id();
                let request = json!({
                    "id": id, "method": "turn/steer",
                    "params": {
                        "threadId": input.thread_id, "expectedTurnId": input.turn_id,
                        "input": [{"type":"text","text":format!("User answers: {}", json!(replies)), "text_elements":[]}]
                    }
                });
                if peer
                    .request::<Value, _>(id, &request, "turn/steer")
                    .await
                    .is_err()
                {
                    tracing::warn!("Codex could not receive the answer in its original turn");
                }
            }
        });
        true
    }
}
