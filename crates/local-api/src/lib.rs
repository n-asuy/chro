//! Local API + CLI bridge.
//!
//! Reproduces the reconstructed design: the GUI exposes its state over a local
//! API after the window is visible, and writes a discovery file the CLI reads
//! to connect. The GUI never blocks the first window on API readiness.
//!
//! The transport is a loopback listener protected by a per-process bearer
//! token stored in a private, atomically replaced discovery file. A future
//! Unix-domain-socket transport can still slot in behind the same `serve_in`
//! entry point without exposing UI state across threads.

pub mod server;

pub use server::{
    read_discoveries, select_discovery, ApiState, BackendContractResponse, BackendIdentityResponse,
    BackendPhaseResponse, BackendResponse, CommandAppliedResponse, CommandRefusal,
    DiffSummaryResponse, DiscoveryRecord, DiscoverySelector, DiscoveryTarget, HealthResponse,
    LayoutPaneResponse, LayoutTabKindResponse, LayoutTabResponse, LayoutViewsResponse,
    LocalApiSurface, OpenRequest, ProviderStatusResponse, ProvidersResponse, ServerError,
    SessionProjectResponse, SessionTaskResponse, SessionsResponse, SetTabTitleRequest, ViewApplied,
    WorktreeRefreshStateResponse, WorktreeStatusResponse,
};
