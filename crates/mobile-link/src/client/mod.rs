//! The phone's link to a paired desktop (feature `client`): E2EE v2 (`mobile-link`) over a
//! WebSocket, the RPC envelopes of the device dispatcher, router calls through
//! the `request` RPC, and `/streams/*` subscriptions.
mod channel;
mod connection;
mod error;
mod pairing;
mod socket;
mod subscription;
mod wire;

pub use channel::LinkLimits;
pub use connection::{
    Link, LinkHost, LinkState, LinkTiming, LivenessPolicy, ReconnectSchedule, API_GENERATION,
    MESSAGE_PARTS_CAPABILITY,
};
pub use error::{LinkError, RpcError};
pub use pairing::{
    proposal_value, MemoryProposalStore, Paired, PairingCoordinator, PairingFailure, PairingPhase,
    ProposalStore, EXCHANGE_ATTEMPT_TIMEOUT, PAIRING_WINDOW, TICKET_EXCHANGE_CAPABILITY,
};
pub use socket::{Connector, MemorySocket, Message, Socket, SocketClosed, WebSocketConnector};
pub use subscription::{StreamEvent, Subscription};
pub use wire::{HttpMethod, RawRequest, RawResponse};

#[cfg(any(test, feature = "testing"))]
pub mod testing;
#[cfg(test)]
mod tests;
