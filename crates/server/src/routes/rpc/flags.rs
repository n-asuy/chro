//! Feature-flag registry endpoint.
//!
//! Exposes only the public key and effective value. Registry ownership and
//! rollout metadata remain server-internal.

use axum::{routing::get, Json, Router};
pub(crate) use server_contract::{FlagRegistryResponse, FlagView};

use crate::AppState;

pub(super) fn router() -> Router<AppState> {
    Router::new().route("/flags/registry", get(get_flag_registry))
}

async fn get_flag_registry() -> Json<FlagRegistryResponse> {
    let resolved = domain_rules::flags::resolve_all();

    let flags = domain_rules::flags::registry()
        .into_iter()
        .map(|meta| {
            let enabled = resolved
                .get(meta.key)
                .copied()
                .unwrap_or(meta.default_enabled);
            FlagView {
                key: meta.key.into(),
                enabled,
            }
        })
        .collect();

    Json(FlagRegistryResponse { flags })
}
