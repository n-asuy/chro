//! Rendezvous for a single frame. Only the Mac UI can produce pixels. A
//! phone can leave one unanswered request, never start or resume capture.
//! Frames go directly to that request, with no replay buffer or disk copy.
use std::{collections::HashMap, sync::Mutex, time::Duration};

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::{operator::DeviceAdmission, AppState};

#[derive(Default)]
pub(super) struct Requests(Mutex<HashMap<Uuid, Pending>>);

struct Pending {
    id: Uuid,
    sender: oneshot::Sender<Bytes>,
    polled: bool,
}

impl Requests {
    pub(super) fn cancel(&self, device: Uuid) {
        self.0.lock().unwrap().remove(&device);
    }

    fn take(&self, device: Uuid, request: Uuid) -> Option<Pending> {
        let mut pending = self.0.lock().unwrap();
        if pending.get(&device)?.id != request {
            return None;
        }
        pending.remove(&device)
    }

    fn wait(&self, device: Uuid) -> Option<(Uuid, oneshot::Receiver<Bytes>)> {
        let mut pending = self.0.lock().unwrap();
        pending.retain(|_, entry| !entry.sender.is_closed());
        if pending.contains_key(&device) {
            return None;
        }
        let id = Uuid::new_v4();
        let (sender, receiver) = oneshot::channel();
        pending.insert(
            device,
            Pending {
                id,
                sender,
                polled: false,
            },
        );
        Some((id, receiver))
    }

    fn current(&self, device: Uuid) -> Option<Uuid> {
        let mut pending = self.0.lock().unwrap();
        let entry = pending.get_mut(&device)?;
        entry.polled = true;
        (!entry.sender.is_closed()).then_some(entry.id)
    }
}

// Mounted exclusively on the paired-device dispatcher. The URL and request
// body never select which device receives a frame.
pub(super) async fn frame(
    State(state): State<AppState>,
    Extension(admission): Extension<DeviceAdmission>,
) -> Response {
    let Some(hub) = state.mobile() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let device = admission.device_id;
    let Some((id, receiver)) = hub.screen.wait(device) else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let reply = tokio::time::timeout(Duration::from_secs(2), receiver).await;
    let polled = hub
        .screen
        .take(device, id)
        .is_some_and(|pending| pending.polled);
    match reply {
        Err(_) if polled => StatusCode::ACCEPTED.into_response(),
        Ok(Ok(bytes)) => (
            [
                (header::CONTENT_TYPE, "image/jpeg"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        _ => StatusCode::NO_CONTENT.into_response(),
    }
}

// The producer side is on the protected desktop router only.
pub(super) async fn pending(
    State(state): State<AppState>,
    Path(device): Path<Uuid>,
) -> Result<Json<Option<Uuid>>, StatusCode> {
    let hub = state.mobile().ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    // Also stop a producer when the device is removed through another UI or CLI.
    // The disk link keeps this registry in memory.
    let devices = hub
        .link()
        .devices()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if !devices.iter().any(|d| d.id == device) {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(hub.screen.current(device)))
}

#[derive(serde::Deserialize)]
pub(super) struct Delivery {
    request: Uuid,
}

pub(super) async fn deliver(
    State(state): State<AppState>,
    Path(device): Path<Uuid>,
    Query(Delivery { request }): Query<Delivery>,
    bytes: Bytes,
) -> StatusCode {
    let Some(hub) = state.mobile() else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    if bytes.len() > 2 * 1024 * 1024 || !bytes.starts_with(&[0xff, 0xd8]) {
        return StatusCode::BAD_REQUEST;
    }
    // Expiry during capture is normal. Never forward to a newer waiter.
    if let Some(entry) = hub.screen.take(device, request) {
        let _ = entry.sender.send(bytes);
    }
    StatusCode::NO_CONTENT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn screen_frames_are_one_shot_and_bound_to_both_device_and_request() {
        let requests = Requests::default();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let (first, rx) = requests.wait(a).unwrap();
        assert!(requests.wait(a).is_none());
        assert!(requests.current(b).is_none());
        drop(rx);
        assert!(requests.current(a).is_none());
        let (second, rx) = requests.wait(a).unwrap();
        assert!(requests.take(a, first).is_none());
        assert!(requests.take(b, second).is_none());
        assert_eq!(requests.current(a), Some(second));
        requests.cancel(a);
        assert!(rx.await.is_err());
        assert!(requests.take(a, second).is_none());
    }
}
