use axum::{http::StatusCode, routing::get, Json, Router};
use serde_json::{json, Value};

#[tokio::test]
async fn launch_settings_use_partial_updates_and_preserve_structured_refusals() {
    tokio::task::LocalSet::new().run_until(async {
        let _driver_runtime = backend_api::test_support::install_tokio();
    let router = Router::new().route("/rpc/executor/launch-settings", get(|| async {
        Json(json!({"launch_args":{"FUTURE_AGENT":"--future"},"question_tool_agents":["CLAUDE_CODE"],"question_tool_disabled":[]}))
    }).put(|Json(body): Json<Value>| async move {
        assert_eq!(body["executor"], "CLAUDE_CODE");
        if body.get("args").is_some() {
            assert_eq!(body["args"], "--model opus");
            assert!(body.get("question_tool").is_none());
            (StatusCode::BAD_REQUEST,Json(json!({"error":{"code":"reserved_flag","flag":"--model"}})))
        } else {
            assert_eq!(body["question_tool"], false);
            (StatusCode::OK,Json(json!({"launch_args":{},"question_tool_agents":["CLAUDE_CODE"],"question_tool_disabled":["CLAUDE_CODE"]})))
        }
    }));
    let (address, server) = super::support::serve(router).await;
    let client = backend_client::native_client(address);
    let initial = client.agent_launch_settings().await.unwrap();
    assert_eq!(initial.launch_args["FUTURE_AGENT"], "--future");
    let off = client
        .update_agent_launch_settings(
            &serde_json::from_value(json!({"executor":"CLAUDE_CODE","question_tool":false}))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        off.question_tool.question_tool_disabled,
        vec!["CLAUDE_CODE"]
    );
    let error = client
        .update_agent_launch_settings(
            &serde_json::from_value(json!({"executor":"CLAUDE_CODE","args":"--model opus"}))
                .unwrap(),
        )
        .await
        .unwrap_err();
    let refusal: Value = serde_json::from_str(&error.to_string()).unwrap();
    assert_eq!(refusal["error"]["code"], "reserved_flag");
    assert_eq!(refusal["error"]["flag"], "--model");
    server.abort();
    }).await;
}
