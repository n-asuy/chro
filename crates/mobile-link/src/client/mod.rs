//! The phone's link to a paired desktop (feature `client`): E2EE (`mobile-link`) over a
//! WebSocket, the RPC envelopes of the device dispatcher (`crate::wire`), router
//! calls through the `request` RPC, and `/streams/*` subscriptions.
mod channel;
mod connection;
mod error;
mod pairing;
mod socket;
mod subscription;
mod wire;

pub use crate::routes::HttpMethod;
pub use channel::LinkLimits;
pub use connection::{Link, LinkHost, LinkState, LinkTiming, LivenessPolicy, ReconnectSchedule};
pub use error::LinkError;
pub use pairing::{
    proposal_value, MemoryProposalStore, Paired, PairingCoordinator, PairingFailure, PairingPhase,
    ProposalStore, EXCHANGE_ATTEMPT_TIMEOUT, PAIRING_WINDOW,
};
pub use socket::{Connector, MemorySocket, Message, Socket, SocketClosed, WebSocketConnector};
pub use subscription::{StreamEvent, Subscription};
pub use wire::{RawRequest, RawResponse};

#[cfg(any(test, feature = "testing"))]
pub mod testing;
#[cfg(test)]
mod tests;
