//! Phones paired with this computer (Settings › Mobile). Pairing itself
//! needs the phone's camera, so it stays in the app.

use std::sync::Arc;

use axum::extract::{Path, State};
use chrono::{DateTime, TimeZone, Utc};
use server_contract::operator::{
    api::{DeviceList, DeviceRevoked, DeviceView},
    ErrorCode,
};
use uuid::Uuid;

use super::{V1Error, V1Result, V1};
use crate::{
    mobile::{link::PairedDevice, MobileHub},
    AppState,
};

fn at(epoch_ms: u64) -> DateTime<Utc> {
    i64::try_from(epoch_ms)
        .ok()
        .and_then(|ms| Utc.timestamp_millis_opt(ms).single())
        .unwrap_or_default()
}

fn view(device: PairedDevice) -> DeviceView {
    DeviceView {
        id: device.id,
        name: device.name,
        paired_at: at(device.paired_at),
        last_seen_at: device.last_seen_at.map(at),
    }
}

async fn hub(state: &AppState) -> Result<Arc<MobileHub>, V1Error> {
    state.mobile_when_started().await.ok_or_else(|| {
        V1Error::new(
            ErrorCode::RuntimeNotRunning,
            "phone pairing is not running on this server",
        )
    })
}

async fn paired(hub: &MobileHub) -> Result<Vec<PairedDevice>, V1Error> {
    let link = hub.link();
    tokio::task::spawn_blocking(move || link.devices())
        .await
        .map_err(|err| V1Error::new(ErrorCode::Internal, err.to_string()))?
        .map_err(|err| V1Error::new(ErrorCode::Internal, err.0))
}

pub(crate) async fn list(State(state): State<AppState>) -> V1Result<DeviceList> {
    let hub = hub(&state).await?;
    Ok(V1(DeviceList {
        devices: paired(&hub).await?.into_iter().map(view).collect(),
    }))
}

/// A device by id, id prefix (3+ characters) or exact name.
fn select(devices: &[PairedDevice], selector: &str) -> Result<Uuid, V1Error> {
    let selector = selector.trim();
    if let Ok(id) = Uuid::parse_str(selector) {
        return Ok(id);
    }
    let matches: Vec<&PairedDevice> = devices
        .iter()
        .filter(|device| {
            device.name == selector
                || (selector.len() >= 3 && device.id.to_string().starts_with(selector))
        })
        .collect();
    match matches.as_slice() {
        [device] => Ok(device.id),
        [] => {
            Err(V1Error::not_found(format!("paired device '{selector}'"))
                .with_next("chro device list"))
        }
        many => Err(V1Error::from(
            server_contract::operator::ErrorBody::new(
                ErrorCode::Ambiguous,
                format!("'{selector}' matches more than one paired device"),
            )
            .with_candidates(many.iter().map(|device| device.id.to_string()).collect()),
        )),
    }
}

/// Unpair a device; its open connections end at once.
pub(crate) async fn revoke(
    State(state): State<AppState>,
    Path(selector): Path<String>,
) -> V1Result<DeviceRevoked> {
    let hub = hub(&state).await?;
    let id = select(&paired(&hub).await?, &selector)?;
    let removed = hub
        .revoke(id)
        .await
        .map_err(|err| V1Error::new(ErrorCode::Internal, err.0))?;
    if !removed {
        return Err(V1Error::not_found(format!("paired device {id}")));
    }
    Ok(V1(DeviceRevoked { id }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: u128, name: &str) -> PairedDevice {
        PairedDevice {
            id: Uuid::from_u128(id),
            name: name.into(),
            paired_at: 0,
            last_seen_at: None,
            last_source: None,
            scopes: Vec::new(),
        }
    }

    #[test]
    fn devices_are_chosen_by_id_prefix_or_name() {
        let devices = [
            device(0xabc1 << 112, "iPhone"),
            device(0xabc2 << 112, "iPad"),
        ];
        assert_eq!(select(&devices, "iPad").unwrap(), devices[1].id);
        assert_eq!(select(&devices, "abc1").unwrap(), devices[0].id);
        let ambiguous = select(&devices, "abc").unwrap_err();
        assert_eq!(ambiguous.0.code, ErrorCode::Ambiguous);
        assert_eq!(ambiguous.0.candidates.len(), 2);
        assert_eq!(
            select(&devices, "Pixel").unwrap_err().0.code,
            ErrorCode::NotFound
        );
    }

    #[test]
    fn epoch_milliseconds_become_times() {
        assert_eq!(at(1_700_000_000_000).timestamp(), 1_700_000_000);
    }
}
