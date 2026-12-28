//! This server process's identity as clients see it: a fresh runtime id, the
//! owner token that opens the operator API, and the `runtime.json` that
//! publishes both next to the database.

use std::path::{Path, PathBuf};

use anyhow::bail;
use chrono::{DateTime, Utc};
use server_contract::operator::{
    runtime_file::{self, RuntimeFile},
    CONTRACT_REV,
};
use uuid::Uuid;

/// Environment variable naming the runtime file of the server an agent was
/// started by, so `chro` inside a session talks to that server even when
/// several run on one machine.
pub(crate) const RUNTIME_FILE_ENV: &str = "CHRO_RUNTIME_FILE";

/// Fresh process ownership marker, independent of the shared runtime-file path.
pub(crate) const SERVER_INSTANCE_ENV: &str = "CHRO_SERVER_INSTANCE";

/// Pins the owner token instead of generating one, for servers whose clients
/// are configured out of band (a control plane hands the same value to its
/// CLI as `CHRO_API_TOKEN`).
const OWNER_TOKEN_ENV: &str = "CHRO_OWNER_TOKEN";

/// The credential a launcher (the desktop app) hands the server it starts.
/// The server accepts exactly one credential, so this one becomes the owner
/// token that `runtime.json` publishes.
const LAUNCHER_TOKEN_ENV: &str = "CHRO_API_TOKEN";

#[derive(Debug, Clone)]
pub(crate) struct RuntimeIdentity {
    pub runtime_id: String,
    pub owner_token: String,
    pub pid: u32,
    pub url: String,
    pub file: PathBuf,
    pub db_path: PathBuf,
    pub started_at: DateTime<Utc>,
    pub started: std::time::Instant,
    sidecar: PathBuf,
}

impl RuntimeIdentity {
    pub fn new(db_path: &Path, url: String) -> anyhow::Result<Self> {
        let pinned = std::env::var(OWNER_TOKEN_ENV).ok();
        let launcher = std::env::var(LAUNCHER_TOKEN_ENV).ok();
        // Consume the launch credential before validation can return early or
        // any executor can inherit this server's environment.
        std::env::remove_var(LAUNCHER_TOKEN_ENV);
        let owner_token = owner_token(pinned, launcher)?;
        let file = runtime_file::path_for_database(db_path);
        let sidecar = std::env::var_os("CHRO_SIDECAR_DISCOVERY")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| file.with_file_name("sidecar-v1.json"));
        if sidecar == file || sidecar == db_path {
            bail!("sidecar discovery needs its own file");
        }
        Ok(Self {
            runtime_id: Uuid::new_v4().to_string(),
            owner_token,
            pid: std::process::id(),
            url,
            file,
            db_path: db_path.to_owned(),
            started_at: Utc::now(),
            started: std::time::Instant::now(),
            sidecar,
        })
    }

    /// The directory holding the database and `runtime.json`: the profile.
    #[cfg(feature = "parity-fixture")]
    pub fn database_dir(&self) -> &Path {
        self.file.parent().unwrap_or_else(|| Path::new("."))
    }

    pub fn log_path(&self) -> PathBuf {
        self.file.with_file_name("logs").join("server.log")
    }

    // Publish runtime.json last so its appearance signals both files are ready.
    pub fn publish(&self) -> std::io::Result<()> {
        runtime_file::write_private_json(
            &self.sidecar,
            &serde_json::json!({
                "schema_version": 1,
                "pid": self.pid,
                "base_url": self.url,
                "token": self.owner_token,
                "runtime_id": self.runtime_id,
                "version": env!("CARGO_PKG_VERSION"),
                "contract_rev": CONTRACT_REV,
                "started_at": self.started_at,
            }),
        )?;
        runtime_file::write(
            &self.file,
            &RuntimeFile {
                runtime_id: self.runtime_id.clone(),
                pid: self.pid,
                url: self.url.clone(),
                owner_token: self.owner_token.clone(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                contract_rev: CONTRACT_REV.to_string(),
                started_at: self.started_at,
            },
        )
        .inspect_err(|_| self.retire())
    }

    fn retire_sidecar(&self) -> std::io::Result<()> {
        let bytes = std::fs::read(&self.sidecar)?;
        let record: serde_json::Value = serde_json::from_slice(&bytes)?;
        // Only a legacy launcher record can fall back to PID. Never let a
        // recycled PID override a different runtime id.
        let owned = match record.get("runtime_id") {
            Some(id) => id == &self.runtime_id,
            None => record["pid"] == self.pid,
        };
        if owned {
            std::fs::remove_file(&self.sidecar)?;
        }
        Ok(())
    }

    pub fn retire(&self) {
        if let Err(err) = self.retire_sidecar() {
            if err.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%err, "failed to retire sidecar discovery");
            }
        }
        match runtime_file::remove_if_owned(&self.file, &self.runtime_id) {
            Ok(true) => tracing::info!(path = %self.file.display(), "removed runtime file"),
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(path = %self.file.display(), "failed to remove runtime file: {err}")
            }
        }
    }
}

/// The one credential this server accepts and publishes: the pinned token,
/// else the launcher's, else a fresh one. Two different configured values
/// would leave clients holding a token the server refuses.
fn owner_token(pinned: Option<String>, launcher: Option<String>) -> anyhow::Result<String> {
    let configured = |value: Option<String>| {
        value
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let token = match (configured(pinned), configured(launcher)) {
        (Some(pinned), Some(launcher)) if pinned != launcher => {
            bail!("{OWNER_TOKEN_ENV} and {LAUNCHER_TOKEN_ENV} name different credentials")
        }
        (Some(token), _) | (None, Some(token)) => token,
        (None, None) => {
            return Ok(format!(
                "{}{}",
                Uuid::new_v4().simple(),
                Uuid::new_v4().simple()
            ))
        }
    };
    if token.len() < 32 || token.bytes().any(|byte| byte.is_ascii_control()) {
        bail!("the owner token must be at least 32 printable bytes");
    }
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retire_spares_a_successor_even_when_the_pid_matches() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db.sqlite");
        let mut first = RuntimeIdentity::new(&db, "http://localhost".into()).unwrap();
        first.sidecar = dir.path().join("custom/discovery.json");
        first.publish().unwrap();
        let mut next = first.clone();
        next.runtime_id = Uuid::new_v4().to_string();
        next.publish().unwrap();
        first.retire();
        assert_eq!(
            runtime_file::read(&next.file).unwrap().runtime_id,
            next.runtime_id
        );
        assert!(next.sidecar.exists());
        next.retire();
        assert!(!next.sidecar.exists());
        assert!(!next.file.exists());
    }

    #[test]
    fn every_server_start_has_a_fresh_instance_even_on_the_same_database() {
        let first = RuntimeIdentity::new(
            Path::new("/tmp/identity-test/db.sqlite"),
            "http://127.0.0.1:0".into(),
        )
        .unwrap();
        let second =
            RuntimeIdentity::new(Path::new("/tmp/identity-test/db.sqlite"), first.url.clone())
                .unwrap();
        assert_eq!(first.file, second.file);
        assert_ne!(first.runtime_id, second.runtime_id);
        assert!(Uuid::parse_str(&first.runtime_id).is_ok());
    }

    #[test]
    fn launcher_credential_is_consumed_even_when_validation_fails() {
        const CHILD: &str = "CHRO_IDENTITY_CONSUMPTION_TEST";
        if let Ok(mode) = std::env::var(CHILD) {
            let result = RuntimeIdentity::new(
                Path::new("/tmp/identity-test/db.sqlite"),
                "http://127.0.0.1:0".into(),
            );
            assert!(std::env::var_os(LAUNCHER_TOKEN_ENV).is_none());
            assert_eq!(result.is_ok(), mode == "valid");
            if let Ok(identity) = result {
                assert_eq!(identity.owner_token, TOKEN);
            }
            return;
        }
        for (mode, launcher, pinned) in [
            ("short", "short", None),
            ("valid", TOKEN, None),
            (
                "conflict",
                TOKEN,
                Some("abcdefghijabcdefghijabcdefghij0123"),
            ),
        ] {
            let mut command = process::std_command(std::env::current_exe().unwrap());
            command.args(["--exact", "runtime_identity::tests::launcher_credential_is_consumed_even_when_validation_fails", "--nocapture"])
                .env(CHILD, mode).env(LAUNCHER_TOKEN_ENV, launcher).env_remove(OWNER_TOKEN_ENV);
            if let Some(pinned) = pinned {
                command.env(OWNER_TOKEN_ENV, pinned);
            }
            assert!(command.status().unwrap().success(), "{mode}");
        }
    }

    const TOKEN: &str = "01234567890123456789012345678901";

    #[test]
    fn a_launched_server_publishes_the_credential_its_launcher_gave_it() {
        assert_eq!(owner_token(None, Some(TOKEN.into())).unwrap(), TOKEN);
    }

    #[test]
    fn a_pinned_token_is_published_and_must_agree_with_the_launcher() {
        assert_eq!(owner_token(Some(TOKEN.into()), None).unwrap(), TOKEN);
        assert_eq!(
            owner_token(Some(TOKEN.into()), Some(TOKEN.into())).unwrap(),
            TOKEN
        );
        let other = "abcdefghijabcdefghijabcdefghij0123";
        assert!(owner_token(Some(TOKEN.into()), Some(other.into())).is_err());
    }

    #[test]
    fn an_unconfigured_server_mints_a_long_token_and_short_overrides_are_refused() {
        assert_eq!(owner_token(None, Some("  ".into())).unwrap().len(), 64);
        assert!(owner_token(None, Some("short".into())).is_err());
        assert!(owner_token(Some("short".into()), None).is_err());
    }
}
