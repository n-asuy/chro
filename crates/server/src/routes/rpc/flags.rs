//! Feature-flag registry endpoint.
//!
//! Exposes only the public key and effective value. Registry ownership and
//! rollout metadata remain server-internal.

use axum::{routing::get, Json, Router};
use serde::Serialize;

use crate::AppState;

pub(super) fn router() -> Router<AppState> {
    Router::new().route("/flags/registry", get(get_flag_registry))
}

#[derive(Debug, Serialize)]
struct FlagView {
    key: &'static str,
    enabled: bool,
}

#[derive(Debug, Serialize)]
struct FlagRegistryResponse {
    flags: Vec<FlagView>,
}

async fn get_flag_registry() -> Json<FlagRegistryResponse> {
    let resolved = analytics::flags::resolve_all().await;

    let flags = analytics::flags::registry()
        .into_iter()
        .map(|meta| {
            let enabled = resolved
                .get(meta.key)
                .copied()
                .unwrap_or(meta.default_enabled);
            FlagView {
                key: meta.key,
                enabled,
            }
        })
        .collect();

    Json(FlagRegistryResponse { flags })
}
