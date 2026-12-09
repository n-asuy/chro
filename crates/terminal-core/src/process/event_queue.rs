//! The terminal output queue: a bounded channel between the PTY reader thread
//! and whoever consumes the terminal. Output is delivered as raw byte chunks;
//! decoding and scrollback are the consumer's concern.
//!
//! The reader thread blocks on a full queue, so a noisy child backpressures
//! its PTY. The consumer awaits [`EventQueue::recv`], which wakes its task
//! when output arrives; nothing polls the queue.

use crate::TerminalOutput;

const MAX_PENDING_CHUNKS: usize = 256;

/// The producer side, owned by the PTY reader and wait threads.
pub type EventSender = async_channel::Sender<TerminalOutput>;

/// Receiver side handed to the consumer; the PTY threads own the senders.
pub struct EventQueue {
    rx: async_channel::Receiver<TerminalOutput>,
}

impl EventQueue {
    pub fn new() -> (EventSender, EventQueue) {
        // Bound retained PTY output to roughly 2 MiB at the reader's 8 KiB
        // chunk size. A noisy child then backpressures its PTY instead of
        // growing the desktop process without limit while the UI is busy.
        let (tx, rx) = async_channel::bounded(MAX_PENDING_CHUNKS);
        (tx, EventQueue { rx })
    }

    /// The next output chunk or exit, in the order the PTY produced them.
    /// Resolves to `None` once every sender is gone and the queue is empty,
    /// which happens right after the exit event.
    pub async fn recv(&self) -> Option<TerminalOutput> {
        self.rx.recv().await.ok()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use futures::executor::block_on;
    use futures::FutureExt;

    use super::*;

    #[test]
    fn output_queue_applies_backpressure_at_the_fixed_capacity() {
        let (sender, queue) = EventQueue::new();
        for _ in 0..MAX_PENDING_CHUNKS {
            sender.try_send(TerminalOutput::Bytes(vec![0])).unwrap();
        }
        assert!(matches!(
            sender.try_send(TerminalOutput::Bytes(vec![1])),
            Err(async_channel::TrySendError::Full(_))
        ));
        for _ in 0..MAX_PENDING_CHUNKS {
            assert!(matches!(
                queue.recv().now_or_never(),
                Some(Some(TerminalOutput::Bytes(bytes))) if bytes == [0]
            ));
        }
        assert!(
            queue.recv().now_or_never().is_none(),
            "an empty queue with live senders keeps waiting"
        );
        sender.try_send(TerminalOutput::Bytes(vec![1])).unwrap();
        assert!(matches!(
            queue.recv().now_or_never(),
            Some(Some(TerminalOutput::Bytes(bytes))) if bytes == [1]
        ));
    }

    #[test]
    fn a_waiting_receiver_wakes_on_output_from_another_thread_and_ends_after_exit() {
        let (sender, queue) = EventQueue::new();
        let (done_tx, done_rx) = mpsc::channel();
        let consumer = std::thread::spawn(move || {
            let mut events = Vec::new();
            while let Some(event) = block_on(queue.recv()) {
                events.push(event);
            }
            done_tx.send(events).unwrap();
        });
        std::thread::sleep(Duration::from_millis(20));
        sender
            .send_blocking(TerminalOutput::Bytes(b"out".to_vec()))
            .unwrap();
        sender
            .send_blocking(TerminalOutput::Exited { code: Some(3) })
            .unwrap();
        drop(sender);

        let events = done_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("the receiver wakes for each event and ends when the senders drop");
        consumer.join().unwrap();
        assert!(matches!(
            events.as_slice(),
            [
                TerminalOutput::Bytes(bytes),
                TerminalOutput::Exited { code: Some(3) }
            ] if bytes == b"out"
        ));
    }
}
