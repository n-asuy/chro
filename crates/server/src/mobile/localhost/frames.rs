use axum::{
    body::Bytes,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{
    io::Cursor,
    sync::atomic::{AtomicU64, Ordering},
};
use tokio::sync::watch;

#[derive(Default)]
pub(super) struct Frames {
    latest: watch::Sender<(u64, Bytes)>,
    delivered: AtomicU64,
}

impl Frames {
    pub fn seq(&self) -> u64 {
        self.latest.borrow().0
    }

    pub fn publish(&self, data: &str) -> bool {
        const MAX: usize = 2 * 1024 * 1024;
        if data.len() > MAX.div_ceil(3) * 4 {
            return false;
        }
        let Ok(bytes) = STANDARD.decode(data) else {
            return false;
        };
        if bytes.len() > MAX || !bytes.starts_with(&[0xff, 0xd8]) {
            return false;
        }
        let reader = image::ImageReader::with_format(Cursor::new(&bytes), image::ImageFormat::Jpeg);
        if !matches!(reader.into_dimensions(), Ok((1..=1600, 1..=1600))) {
            return false;
        }
        self.latest.send_if_modified(|(seq, frame)| {
            if frame.as_ref() == bytes {
                return false;
            }
            *seq += 1;
            *frame = Bytes::from(bytes);
            true
        });
        true
    }

    pub fn close(&self) {
        self.latest.send_replace((0, Bytes::new()));
    }

    pub async fn next(&self, force: bool) -> Response {
        let mut receiver = self.latest.subscribe();
        loop {
            {
                let (seq, bytes) = &*receiver.borrow_and_update();
                if *seq == 0 {
                    return StatusCode::NO_CONTENT.into_response();
                }
                if self.delivered.fetch_max(*seq, Ordering::Relaxed) < *seq || force {
                    return (
                        [
                            (header::CONTENT_TYPE, "image/jpeg"),
                            (header::CACHE_CONTROL, "no-store"),
                        ],
                        bytes.clone(),
                    )
                        .into_response();
                }
            }
            if receiver.changed().await.is_err() {
                return StatusCode::NO_CONTENT.into_response();
            }
        }
    }
}
