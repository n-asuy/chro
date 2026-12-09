//! A page cannot spawn a pseudo-terminal, so every terminal operation is
//! `Unsupported`. The web client's terminal surfaces read the server's
//! transcripts instead.

use ui_core::host::{Handle, HostError, HostFuture, HostStream, PtyEvent, PtySpec, Terminals};

use crate::js::ready;

pub struct WebTerminals;

impl Terminals for WebTerminals {
    fn spawn_pty(&self, _spec: PtySpec) -> HostFuture<(Handle, HostStream<PtyEvent>)> {
        ready(Err(HostError::Unsupported))
    }

    fn write_pty(&self, _id: Handle, _bytes: Vec<u8>) -> HostFuture<()> {
        ready(Err(HostError::Unsupported))
    }

    fn resize_pty(&self, _id: Handle, _columns: u16, _rows: u16) -> HostFuture<()> {
        ready(Err(HostError::Unsupported))
    }

    fn close_pty(&self, _id: Handle) -> HostFuture<()> {
        ready(Err(HostError::Unsupported))
    }
}

#[cfg(test)]
mod tests {
    use ui_core::host::{Handle, HostError, PtySpec, Terminals as _, contract_tests};
    use wasm_bindgen_test::wasm_bindgen_test;

    use super::WebTerminals;

    fn spec() -> PtySpec {
        PtySpec {
            cwd: "/".into(),
            executable: None,
            args: Vec::new(),
            environment: Vec::new(),
            columns: 80,
            rows: 24,
            login_shell: true,
        }
    }

    #[wasm_bindgen_test]
    async fn every_terminal_operation_is_unsupported() {
        contract_tests::terminals_respect_capabilities(&WebTerminals, &crate::CAPABILITIES, spec())
            .await;
        let block_on = futures::executor::block_on;
        assert_eq!(
            block_on(WebTerminals.write_pty(Handle(1), b"x".to_vec())),
            Err(HostError::Unsupported)
        );
        assert_eq!(
            block_on(WebTerminals.resize_pty(Handle(1), 80, 24)),
            Err(HostError::Unsupported)
        );
        assert_eq!(
            block_on(WebTerminals.close_pty(Handle(1))),
            Err(HostError::Unsupported)
        );
    }
}
