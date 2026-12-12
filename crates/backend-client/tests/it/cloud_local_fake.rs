//! Cloud transport checks use only loopback fakes and invented account data.
use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use backend_client::{ExecutionLocation, SendTaskMessageRequest};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

type Requests = Arc<Mutex<Vec<(String, Value)>>>;

#[tokio::test]
async fn cloud_access_machine_actions_and_locations_match_the_wire() {
    tokio::task::LocalSet::new().run_until(async {
        let _driver_runtime = backend_api::test_support::install_tokio();
    let seen = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let app = Router::new()
        .route("/rpc/cloud/status", get(|| async { Json(json!({"configured":true,"signed_in":true,"email":"fake@example.test","busy":false,"sign_in_url":null,"error":null})) }))
        .route("/rpc/cloud/sessions/:task/agent-sign-in/:agent/:action", post(|axum::extract::Path((_task, agent, action)): axum::extract::Path<(String,String,String)>, State(seen): State<Requests>, body: axum::body::Bytes| async move { let body = serde_json::from_slice(&body).unwrap_or(json!({})); seen.lock().unwrap().push((format!("{agent}/{action}"), body)); Json(json!({"flow":{"phase":"waiting"}})) }))
        .route("/rpc/cloud/sessions/:task/agent-sign-in", get(|| async { Json(json!({"agents":[{"agent":"codex","signed_in":false,"flow":{"phase":"future_phase","prompt":{"url":"https://example.test/device","user_code":"ABCD-EFGH","needs_code":false},"error":null}}]})) }))
        .route("/rpc/cloud/sessions/:task/screen", post(|| async { Json(json!({"url":"https://example.test/_screen/"})) }))
        .route("/rpc/tasks/:task/messages", post(|State(seen): State<Requests>, Json(body): Json<Value>| async move { seen.lock().unwrap().push(("message".into(), body)); Json(json!({"execution_id": uuid::Uuid::nil(),"task_run_id":uuid::Uuid::nil(),"task_id":uuid::Uuid::nil(),"project_id":uuid::Uuid::nil(),"executor_session_id":uuid::Uuid::nil(),"task_slug":null,"task_run_slug":null})) }))
        .route("/rpc/executions/claude", post(|State(seen): State<Requests>, Json(body): Json<Value>| async move { seen.lock().unwrap().push(("start".into(), body)); Json(json!({"execution_id": uuid::Uuid::nil(),"task_run_id":uuid::Uuid::nil(),"task_id":uuid::Uuid::nil(),"project_id":uuid::Uuid::nil(),"executor_session_id":uuid::Uuid::nil(),"task_slug":null,"task_run_slug":null})) }))
        .with_state(seen.clone());
    let (address, server) = super::support::serve(app).await;
    let client = backend_client::native_client(address);
    let status = client.cloud_status().await.unwrap();
    assert_eq!(status.email.as_deref(), Some("fake@example.test"));
    let task = backend_client::TaskId::from_uuid(uuid::Uuid::nil());
    client
        .cloud_agent_sign_in_start(task, "claude")
        .await
        .unwrap();
    client
        .cloud_agent_sign_in_code(task, "claude", "abc#def")
        .await
        .unwrap();
    client
        .cloud_agent_sign_in_cancel(task, "claude")
        .await
        .unwrap();
    let agents = client.cloud_agent_sign_in_status(task).await.unwrap();
    assert_eq!(
        agents.agents[0].flow.as_ref().unwrap().phase,
        "future_phase"
    );
    assert!(!agents.agents[0].flow.as_ref().unwrap().in_progress());
    let screen = client.cloud_screen(task).await.unwrap();
    assert_eq!(screen.url, "https://example.test/_screen/");
    let mut message = SendTaskMessageRequest::auto("hello");
    message.execution_location = Some(ExecutionLocation::Cloud.to_string());
    client.send_task_message(task, &message).await.unwrap();
    client
        .send_task_message(task, &SendTaskMessageRequest::auto("again"))
        .await
        .unwrap();
    let request = serde_json::from_value(json!({"prompt":"first","workspace_path":"/tmp/fake-repository", "execution_location":"cloud"})).unwrap();
    client.start_execution_session(&request).await.unwrap();
    let requests = seen.lock().unwrap();
    assert_eq!(
        requests[1],
        ("claude/code".into(), json!({"code":"abc#def"}))
    );
    assert_eq!(requests[3].1["execution_location"], "cloud");
    assert!(requests[4].1.get("execution_location").is_none());
    assert_eq!(requests[5].1["execution_location"], "cloud");
    server.abort();
    }).await;
}
