//! The microphone's lifetime is confined to the main queue.
use std::sync::Arc;

use crate::{audio_input::AudioSource, session::Feed};

pub type OnLevels = Arc<dyn Fn(Vec<f32>) + Send + Sync>;

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use crate::audio_input::{first_channel, AudioInput};
    use domain_rules::voice_level::LevelMeter;
    use std::{cell::RefCell, sync::Mutex};

    thread_local! {
        static INPUT: RefCell<Option<AudioInput>> = const { RefCell::new(None) };
    }

    pub fn listen(source: AudioSource, feed: Feed, levels: OnLevels) -> Result<(), String> {
        let meter = Mutex::new(LevelMeter::default());
        let input = AudioInput::start(source, move |buffer, rate| {
            let Some(samples) = first_channel(buffer) else {
                return;
            };
            feed.push(samples, rate);
            let values = meter
                .lock()
                .map(|mut meter| meter.feed(samples, rate))
                .unwrap_or_default();
            if !values.is_empty() {
                levels(values);
            }
        })?;
        INPUT.with(|slot| *slot.borrow_mut() = Some(input));
        Ok(())
    }

    pub fn hang_up() {
        INPUT.with(|slot| slot.borrow_mut().take());
    }
}

pub async fn listen(
    source: AudioSource,
    feed: Feed,
    levels: OnLevels,
) -> anyhow::Result<Result<(), String>> {
    on_main(move || {
        #[cfg(target_os = "macos")]
        {
            platform::listen(source, feed, levels)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (source, feed, levels);
            Err("Dictation is not available on this machine.".into())
        }
    })
    .await
}

pub async fn hang_up() -> anyhow::Result<()> {
    on_main(|| {
        #[cfg(target_os = "macos")]
        platform::hang_up();
    })
    .await
}

async fn on_main<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> anyhow::Result<T> {
    #[cfg(target_os = "macos")]
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        dispatch::Queue::main().exec_async(move || {
            let _ = tx.send(run());
        });
        Ok(rx.await?)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(run())
    }
}
