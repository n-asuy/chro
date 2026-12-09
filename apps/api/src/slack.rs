use serde::Serialize;
use worker::{console_log, Fetch, Headers, Method, Request, RequestInit, Url};

#[derive(Serialize)]
struct SlackMessage {
    text: String,
}

pub struct FeedbackInfo<'a> {
    pub category: &'a str,
    pub message: &'a str,
    pub email: Option<&'a str>,
    pub name: Option<&'a str>,
    pub app_version: Option<&'a str>,
    pub platform: Option<&'a str>,
}

pub async fn notify_feedback(webhook_url: &str, info: &FeedbackInfo<'_>) {
    let mut lines = vec![format!("New {}", info.category)];

    if let Some(who) = info.name.or(info.email) {
        lines.push(format!("From: {}", who));
    }

    lines.push(String::new());
    lines.push(info.message.to_string());

    let mut meta = Vec::new();
    if let Some(version) = info.app_version {
        meta.push(format!("v{}", version));
    }
    if let Some(platform) = info.platform {
        meta.push(platform.to_string());
    }
    if !meta.is_empty() {
        lines.push(String::new());
        lines.push(meta.join(" · "));
    }

    let message = SlackMessage {
        text: lines.join("\n"),
    };

    if let Err(err) = send_slack_message(webhook_url, &message).await {
        console_log!("[slack] Failed to send feedback notification: {:?}", err);
    }
}

async fn send_slack_message(webhook_url: &str, message: &SlackMessage) -> Result<(), String> {
    let url = Url::parse(webhook_url).map_err(|e| format!("Invalid webhook URL: {}", e))?;

    let body = serde_json::to_string(message)
        .map_err(|e| format!("Failed to serialize message: {}", e))?;

    let headers = Headers::new();
    headers
        .set("Content-Type", "application/json")
        .map_err(|e| format!("Failed to set header: {:?}", e))?;

    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(body.into()));

    let request = Request::new_with_init(url.as_str(), &init)
        .map_err(|e| format!("Request error: {:?}", e))?;

    let response = Fetch::Request(request)
        .send()
        .await
        .map_err(|e| format!("Fetch error: {:?}", e))?;

    if response.status_code() != 200 {
        return Err(format!(
            "Slack returned status code: {}",
            response.status_code()
        ));
    }

    Ok(())
}
