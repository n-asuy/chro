//! Process-wide Tokio owner for external HTTP/update work.
//!
//! GPUI executors are intentionally runtime-agnostic. Futures from `reqwest`
//! use Tokio timers and sockets internally and must therefore be spawned on a
//! runtime that Chro owns instead of being polled directly by GPUI.

use std::future::Future;
use std::sync::OnceLock;

static RUNTIME: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();

pub(crate) fn spawn<F>(future: F) -> Result<tokio::task::JoinHandle<F::Output>, String>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    match RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("chro-external-io")
            .enable_all()
            .build()
            .map_err(|error| error.to_string())
    }) {
        Ok(runtime) => Ok(runtime.spawn(future)),
        Err(error) => Err(error.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn futures_spawned_from_a_plain_thread_own_a_tokio_reactor() {
        let task = spawn(async {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            assert!(tokio::runtime::Handle::try_current().is_ok());
            let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap();
            let (mut sender, (mut receiver, _)) = tokio::try_join!(
                tokio::net::TcpStream::connect(listener.local_addr().unwrap()),
                listener.accept(),
            )
            .unwrap();
            sender.write_all(b"ready").await.unwrap();
            let mut bytes = [0; 5];
            receiver.read_exact(&mut bytes).await.unwrap();
            bytes
        })
        .unwrap();

        assert_eq!(&futures::executor::block_on(task).unwrap(), b"ready");
    }
}
