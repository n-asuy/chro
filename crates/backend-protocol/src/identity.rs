//! Identity data; verification and file access belong to backend-client.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityPolicy {
    CompatibleContract,
    UnverifiedTestFixture,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServerIdentityManifest {
    pub schema_version: u32,
    pub source_commit: String,
    pub server_version: String,
    pub contract_revision: String,
    pub contract_fingerprint_sha256: String,
    pub binary_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerifiedServerIdentity {
    pub manifest_path: PathBuf,
    pub source_commit: String,
    pub server_version: String,
    pub contract_revision: String,
    pub contract_fingerprint_sha256: String,
    pub binary_sha256: String,
}
