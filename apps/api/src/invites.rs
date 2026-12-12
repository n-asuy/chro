use crate::error::{ApiError, ApiResult};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use worker::{wasm_bindgen::JsValue, D1Database};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteClaimResult {
    pub code: String,
    pub remaining_uses: i64,
}

#[derive(Deserialize)]
struct InviteSummaryRow {
    max_uses: i64,
    use_count: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteVerifyResult {
    pub valid: bool,
    pub code: String,
    pub remaining_uses: i64,
}

pub async fn verify_invite_code(db: &D1Database, code: &str) -> ApiResult<InviteVerifyResult> {
    let normalized_code = normalize_code(code)?;

    let summary_stmt =
        db.prepare("SELECT max_uses, use_count FROM invite_codes WHERE code = ?1 LIMIT 1");
    let summary = summary_stmt
        .bind(&[JsValue::from_str(&normalized_code)])?
        .first::<InviteSummaryRow>(None)
        .await?;

    match summary {
        Some(row) if row.use_count < row.max_uses => Ok(InviteVerifyResult {
            valid: true,
            code: normalized_code,
            remaining_uses: row.max_uses - row.use_count,
        }),
        Some(_) => Err(ApiError::bad_request(
            "Invite code has already been fully used",
        )),
        None => Err(ApiError::bad_request("Invite code not found")),
    }
}

pub async fn claim_invite_code(db: &D1Database, code: &str) -> ApiResult<InviteClaimResult> {
    let normalized_code = normalize_code(code)?;

    // The predicate and increment share one SQLite write lock. A prior read
    // cannot reserve a use, so admission is based only on affected rows.
    let result = db.prepare(
        "UPDATE invite_codes SET use_count = use_count + 1, updated_at = datetime('now') WHERE code = ?1 AND use_count < max_uses",
    )
        .bind(&[JsValue::from_str(&normalized_code)])?
        .run()
        .await?;
    let changes = result
        .meta()?
        .and_then(|meta| meta.changes)
        .ok_or_else(|| ApiError::internal("Invite claim returned no affected row count"))?;
    if changes != 1 {
        return Err(ApiError::bad_request(
            "Invite code not found or already fully used",
        ));
    }

    let claim_stmt = db.prepare(
        "INSERT INTO invite_claims (id, code, created_at)
         VALUES (?1, ?2, datetime('now'))",
    );
    claim_stmt
        .bind(&[
            JsValue::from_str(&Uuid::new_v4().to_string()),
            JsValue::from_str(&normalized_code),
        ])?
        .run()
        .await
        .map_err(ApiError::from)?;

    let summary = db
        .prepare("SELECT max_uses, use_count FROM invite_codes WHERE code = ?1 LIMIT 1")
        .bind(&[JsValue::from_str(&normalized_code)])?
        .first::<InviteSummaryRow>(None)
        .await?
        .ok_or_else(|| ApiError::internal("Claimed invite code disappeared"))?;
    let remaining = (summary.max_uses - summary.use_count).max(0);
    Ok(InviteClaimResult {
        code: normalized_code,
        remaining_uses: remaining,
    })
}

fn normalize_code(input: &str) -> ApiResult<String> {
    let trimmed = input.trim().to_ascii_uppercase();
    if trimmed.is_empty() {
        return Err(ApiError::bad_request("Invite code is required"));
    }
    Ok(trimmed)
}
