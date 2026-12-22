use super::*;
use serde_json::json;
use tokio::sync::mpsc;

struct Panel {
    prompts: mpsc::UnboundedSender<Value>,
    answers: Mutex<mpsc::UnboundedReceiver<QuestionStatus>>,
}

#[async_trait]
impl ExecutorApprovalService for Panel {
    async fn create_question_approval(
        &self,
        tool: &str,
        input: Value,
    ) -> Result<String, ExecutorApprovalError> {
        assert_eq!(tool, "AskUserQuestion");
        self.prompts.send(input).unwrap();
        Ok("approval".into())
    }

    async fn wait_question_answer(
        &self,
        _: &str,
        cancel: CancellationToken,
    ) -> Result<QuestionStatus, ExecutorApprovalError> {
        let mut answers = self.answers.lock().await;
        tokio::select! {
            _ = cancel.cancelled() => Err(ExecutorApprovalError::Cancelled),
            answer = answers.recv() => answer.ok_or(ExecutorApprovalError::Cancelled),
        }
    }

    async fn create_tool_approval(&self, _: &str) -> Result<String, ExecutorApprovalError> {
        unreachable!()
    }
    async fn wait_tool_approval(
        &self,
        _: &str,
        _: CancellationToken,
    ) -> Result<ApprovalStatus, ExecutorApprovalError> {
        unreachable!()
    }
}

async fn setup() -> (
    FakeServer,
    mpsc::UnboundedReceiver<Value>,
    mpsc::UnboundedSender<QuestionStatus>,
) {
    let (prompts, rx) = mpsc::unbounded_channel();
    let (tx, answers) = mpsc::unbounded_channel();
    let mut server = FakeServer::with_approvals(
        true,
        Some(Arc::new(Panel {
            prompts,
            answers: Mutex::new(answers),
        })),
    );
    server.client.register_session("root").await.unwrap();
    server
        .send(json!({"method":"turn/started","params":{"threadId":"root","turn":{"id":"turn"}}}))
        .await;
    (server, rx, tx)
}

fn message(thread: &str) -> Value {
    json!({"method":"item/completed","params":{"threadId":thread,"turnId":"turn","item":{
        "id":"ask","type":"agentMessage","delivery":"async","phase":"partial_answer",
        "text":"選択してください\n- A\n- B",
        "questions":[{"title":"選択してください","options":["A","B"]},{"title":"理由","options":null}]
    }}})
}

fn request() -> Value {
    json!({"method":"item/tool/requestUserInput","id":23,"params":{
        "threadId":"root","turnId":"turn","itemId":"input","isBlocking":true,
        "questions":[{"id":"q1","question":"Choice?","header":"First","options":[{"label":"A","description":"Example"}]},
                     {"id":"q2","question":"Choice?","header":"Second","options":null}]
    }})
}

#[tokio::test]
async fn async_questions_steer_only_the_original_turn_without_blocking_the_reader() {
    let (mut server, mut prompts, answers) = setup().await;
    server.send(message("child")).await;
    server.send(message("root")).await;
    server.send(message("root")).await;
    // The reader must answer an unrelated RPC before the user responds.
    server.send(mcp_approval_request(7)).await;
    assert_eq!(server.next_reply().await.unwrap()["id"], 7);
    let panel = prompts.try_recv().unwrap();
    assert_eq!(panel["questions"][0]["question"], "選択してください");
    assert_eq!(panel["questions"][0]["options"][1]["label"], "B");
    assert!(prompts.try_recv().is_err());
    answers
        .send(QuestionStatus::Answered {
            answers: HashMap::from([
                ("選択してください".into(), "B".into()),
                ("理由".into(), "自由記述".into()),
            ]),
        })
        .unwrap();
    let sent = server.next_reply().await.unwrap();
    assert_eq!(sent["method"], "turn/steer");
    assert_eq!(sent["params"]["threadId"], "root");
    assert_eq!(sent["params"]["expectedTurnId"], "turn");
    let text = sent["params"]["input"][0]["text"].as_str().unwrap();
    assert!(text.contains("自由記述") && text.contains("\"B\""));
    server
        .send(json!({"id":sent["id"],"result":{"turnId":"turn"}}))
        .await;
}

#[tokio::test]
async fn rpc_questions_map_repeated_titles_to_distinct_ids() {
    let (mut server, mut prompts, answers) = setup().await;
    server.send(request()).await;
    answers
        .send(QuestionStatus::Answered {
            answers: HashMap::from([
                ("Choice?".into(), "A".into()),
                ("Choice? (2)".into(), "my answer".into()),
            ]),
        })
        .unwrap();
    let reply = server.next_reply().await.unwrap();
    assert_eq!(
        prompts.try_recv().unwrap()["questions"][1]["question"],
        "Choice? (2)"
    );
    assert_eq!(
        reply,
        json!({"id":23,"result":{"answers":{
            "q1":{"answers":["A"]},"q2":{"answers":["my answer"]}
        }}})
    );
}

#[tokio::test]
async fn unanswered_questions_never_infer_consent() {
    for status in [
        QuestionStatus::TimedOut,
        QuestionStatus::Resolved { approved: true },
        QuestionStatus::Resolved { approved: false },
    ] {
        let (mut server, _prompts, answers) = setup().await;
        answers.send(status).unwrap();
        server.send(request()).await;
        assert_eq!(
            server.next_reply().await.unwrap(),
            json!({"id":23,"result":{"answers":{}}})
        );
    }
    let (mut server, mut prompts, _answers) = setup().await;
    let mut secret = request();
    secret["params"]["questions"][0]["isSecret"] = json!(true);
    server.send(secret).await;
    assert_eq!(
        server.next_reply().await.unwrap()["result"],
        json!({"answers":{}})
    );
    assert!(prompts.try_recv().is_err());
}

#[tokio::test]
async fn ordinary_markdown_is_not_a_prompt_and_turn_completion_closes_the_panel() {
    let (mut server, mut prompts, _answers) = setup().await;
    let mut plain = message("root");
    plain["params"]["item"]["questions"] = Value::Null;
    server.send(plain).await;
    server.send(message("root")).await;
    server.send(json!({"method":"turn/completed","params":{"threadId":"root","turn":{"id":"turn","status":"completed"}}})).await;
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(2), server.outcome_rx)
            .await
            .unwrap()
            .unwrap(),
        RunOutcome::Succeeded
    );
    assert!(prompts.try_recv().is_ok());
    assert!(prompts.try_recv().is_err());
}
