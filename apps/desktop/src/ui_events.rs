//! Bounded local interaction recording; typed text never enters this buffer.
use ::analytics::dev::{DevEvent, Source};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

const MAX_BUFFER: usize = 2000;
const FLUSH_AT: usize = 50;

#[derive(Default)]
struct Buffer {
    events: VecDeque<DevEvent>,
    dropped: usize,
}

impl Buffer {
    fn push(&mut self, event: &str, props: Value) {
        self.events.push_back(DevEvent {
            source: Source::Frontend,
            event: event.into(),
            props,
            ts: Some(chrono::Utc::now().to_rfc3339()),
            session: None,
        });
        while self.events.len() > MAX_BUFFER {
            self.events.pop_front();
            self.dropped += 1;
        }
    }
    fn flush_with(&mut self, mut deliver: impl FnMut(DevEvent) -> bool) {
        for event in self.drain() {
            let lost = if event.event == "dev_events.dropped" {
                event.props["count"].as_u64().unwrap_or(0) as usize
            } else {
                1
            };
            if !deliver(event) {
                self.dropped += lost;
            }
        }
    }
    fn drain(&mut self) -> Vec<DevEvent> {
        let mut batch = self.events.drain(..).collect::<Vec<_>>();
        if self.dropped > 0 {
            batch.push(DevEvent {
                source: Source::Frontend,
                event: "dev_events.dropped".into(),
                props: json!({"count":self.dropped}),
                ts: None,
                session: None,
            });
            self.dropped = 0;
        }
        batch
    }
}
static BUFFER: OnceLock<Mutex<Buffer>> = OnceLock::new();

pub fn record(event: &str, props: Value) {
    if !::analytics::dev::is_active() {
        return;
    }
    let mut buffer = BUFFER.get_or_init(Default::default).lock().unwrap();
    buffer.push(event, props);
    if buffer.events.len() >= FLUSH_AT {
        buffer.flush_with(::analytics::dev::try_record);
    }
}
pub fn flush() {
    if let Some(buffer) = BUFFER.get() {
        buffer
            .lock()
            .unwrap()
            .flush_with(::analytics::dev::try_record);
    }
}
pub fn start() {
    if !::analytics::dev::should_enable() {
        return;
    }
    let _ = crate::external_io::spawn(async {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            flush();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn backpressure_reports_actual_dropped_events_after_the_sink_recovers() {
        let mut buffer = Buffer::default();
        buffer.push("ui.click", json!({}));
        buffer.push("ui.key", json!({}));
        buffer.flush_with(|_| false);
        assert_eq!(buffer.dropped, 2);
        let mut delivered = Vec::new();
        buffer.flush_with(|event| {
            delivered.push(event);
            true
        });
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].event, "dev_events.dropped");
        assert_eq!(delivered[0].props["count"], 2);
        assert_eq!(buffer.dropped, 0);
    }

    #[test]
    fn overflow_drops_oldest_and_reports_the_count_once() {
        let mut buffer = Buffer::default();
        for i in 0..2003 {
            buffer.push("ui.click", json!({"index":i}));
        }
        let batch = buffer.drain();
        assert_eq!(batch.len(), 2001);
        assert_eq!(batch[0].props["index"], 3);
        assert_eq!(batch.last().unwrap().event, "dev_events.dropped");
        assert_eq!(batch.last().unwrap().props["count"], 3);
        assert!(buffer.drain().is_empty());
    }
}
