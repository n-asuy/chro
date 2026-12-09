mod error;
mod feedback;
mod invites;
mod slack;
mod waitlist;

use error::ApiError;
use feedback::{store_feedback, FeedbackInput};
use invites::{claim_invite_code, verify_invite_code};
use serde::Serialize;
use slack::FeedbackInfo;
use waitlist::{join_waitlist, WaitlistInput};
use worker::{event, Context, Env, Request, Response, Result, RouteContext, Router};

#[event(fetch, respond_with_errors)]
pub async fn main(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    if req.method() == worker::Method::Options {
        return cors_preflight();
    }

    let response = Router::new()
        .get_async("/health", |_req, _ctx| async { Response::ok("ok") })
        .post_async("/waitlist", |mut req, ctx| async move {
            handle_join_waitlist(&mut req, ctx).await
        })
        .post_async("/feedback", |mut req, ctx| async move {
            handle_submit_feedback(&mut req, ctx).await
        })
        .get_async("/invite-codes/:code/verify", |req, ctx| async move {
            handle_verify_invite_code(req, ctx).await
        })
        .post_async("/invite-codes/:code/claim", |req, ctx| async move {
            handle_claim_invite_code(req, ctx).await
        })
        .run(req, env)
        .await?;

    add_cors_headers(response)
}

async fn handle_submit_feedback(req: &mut Request, ctx: RouteContext<()>) -> Result<Response> {
    let payload: FeedbackInput = match req.json().await {
        Ok(body) => body,
        Err(err) => return bad_request(format!("invalid JSON: {}", err)),
    };

    let user_agent = req.headers().get("User-Agent").ok().flatten();

    let db = ctx.env.d1("APP_DB")?;
    let stored = match store_feedback(&db, payload, user_agent.as_deref()).await {
        Ok(stored) => stored,
        Err(err) => return err.into_response(),
    };

    if let Ok(webhook_url) = ctx.env.secret("SLACK_WEBHOOK_URL") {
        let info = FeedbackInfo {
            category: stored.record.category.label(),
            message: &stored.record.message,
            email: stored.email.as_deref(),
            name: stored.name.as_deref(),
            app_version: stored.app_version.as_deref(),
            platform: stored.platform.as_deref(),
        };
        slack::notify_feedback(&webhook_url.to_string(), &info).await;
    }

    json_response(&stored.record)
}

async fn handle_join_waitlist(req: &mut Request, ctx: RouteContext<()>) -> Result<Response> {
    let payload: WaitlistInput = match req.json().await {
        Ok(body) => body,
        Err(err) => return bad_request(format!("invalid JSON: {}", err)),
    };

    let db = ctx.env.d1("APP_DB")?;
    match join_waitlist(&db, payload).await {
        Ok(entry) => json_response(&entry),
        Err(err) => err.into_response(),
    }
}

async fn handle_verify_invite_code(_req: Request, ctx: RouteContext<()>) -> Result<Response> {
    let code = match ctx.param("code") {
        Some(value) => value.to_string(),
        None => return ApiError::bad_request("Missing invite code").into_response(),
    };

    let db = ctx.env.d1("APP_DB")?;
    match verify_invite_code(&db, &code).await {
        Ok(result) => json_response(&result),
        Err(err) => err.into_response(),
    }
}

async fn handle_claim_invite_code(_req: Request, ctx: RouteContext<()>) -> Result<Response> {
    let code = match ctx.param("code") {
        Some(value) => value.to_string(),
        None => return ApiError::bad_request("Missing invite code").into_response(),
    };

    let db = ctx.env.d1("APP_DB")?;
    match claim_invite_code(&db, &code).await {
        Ok(result) => json_response(&result),
        Err(err) => err.into_response(),
    }
}

fn bad_request(message: impl Into<String>) -> Result<Response> {
    let mut response = Response::from_json(&serde_json::json!({ "error": message.into() }))?;
    let headers = response.headers_mut();
    headers.set("Access-Control-Allow-Origin", "*")?;
    headers.set(
        "Access-Control-Allow-Methods",
        "GET, POST, PUT, DELETE, OPTIONS",
    )?;
    headers.set(
        "Access-Control-Allow-Headers",
        "Content-Type",
    )?;
    Ok(response.with_status(400))
}

fn json_response<T: Serialize>(payload: &T) -> Result<Response> {
    let mut response = Response::from_json(payload)?;
    let headers = response.headers_mut();
    headers.set("Content-Type", "application/json")?;
    headers.set("Access-Control-Allow-Origin", "*")?;
    headers.set(
        "Access-Control-Allow-Methods",
        "GET, POST, PUT, DELETE, OPTIONS",
    )?;
    headers.set(
        "Access-Control-Allow-Headers",
        "Content-Type",
    )?;
    Ok(response)
}

fn cors_preflight() -> Result<Response> {
    let mut response = Response::empty()?;
    let headers = response.headers_mut();
    headers.set("Access-Control-Allow-Origin", "*")?;
    headers.set(
        "Access-Control-Allow-Methods",
        "GET, POST, PUT, DELETE, OPTIONS",
    )?;
    headers.set(
        "Access-Control-Allow-Headers",
        "Content-Type",
    )?;
    headers.set("Access-Control-Max-Age", "86400")?;
    Ok(response.with_status(204))
}

fn add_cors_headers(mut response: Response) -> Result<Response> {
    let headers = response.headers_mut();
    headers.set("Access-Control-Allow-Origin", "*")?;
    headers.set(
        "Access-Control-Allow-Methods",
        "GET, POST, PUT, DELETE, OPTIONS",
    )?;
    headers.set(
        "Access-Control-Allow-Headers",
        "Content-Type",
    )?;
    Ok(response)
}
