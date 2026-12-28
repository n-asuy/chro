//! Remote hosts: machines whose agent this computer drives over that agent's
//! HTTP API or SSH, as a third place a session can run beside this computer and
//! Cloud.
//!
//! The registry is a JSON file of non-secret records (`remote-hosts.json`,
//! beside `cloud-settings.json`). Each host's API key lives in the OS
//! keychain under the service `chro-remote-host[-development][-profile-…]`
//! with the host's id as the account; it never enters the database, logs,
//! run logs or the prompt sent to the host. A host's status is derived from a
//! probe each time it is asked for, never stored.

pub mod hermes_api;
pub mod ssh;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use server_contract::{
    RemoteHost, RemoteHostDetails, RemoteHostId, RemoteHostProbe, RemoteHostProtocol,
    RemoteHostStatus, SshOptions, UpdateRemoteHost, UpdateRemoteHostRequest,
};
use uuid::Uuid;

use crate::credentials::{CredentialIdentity, CredentialStore, KeychainCredentials};
use hermes_api::HermesApi;

/// The keychain service of remote host keys.
const KEY_SERVICE: &str = "chro-remote-host";
const REGISTRY_FILE: &str = "remote-hosts.json";

/// One host as the registry stores it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHostRecord {
    pub id: RemoteHostId,
    pub name: String,
    pub base_url: String,
    #[serde(default)]
    pub protocol: RemoteHostProtocol,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshOptions>,
}

impl RemoteHostRecord {
    pub fn with_status(&self, status: RemoteHostStatus) -> RemoteHost {
        RemoteHost {
            id: self.id,
            name: self.name.clone(),
            base_url: self.base_url.clone(),
            protocol: self.protocol,
            enabled: self.enabled,
            status,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct RegistryFile {
    #[serde(default)]
    hosts: Vec<RemoteHostRecord>,
}

/// How a turn on a remote host follows the host when its event stream drops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoteTurnTiming {
    /// The first wait before polling the run's status again.
    pub first_retry: Duration,
    /// Waits double up to this.
    pub max_retry: Duration,
    /// A run whose host stays unreachable this long fails.
    pub lease: Duration,
    /// The event stream counts as dropped after this long without a byte.
    pub stale_stream: Duration,
}

impl Default for RemoteTurnTiming {
    fn default() -> Self {
        Self {
            first_retry: Duration::from_secs(1),
            max_retry: Duration::from_secs(30),
            lease: Duration::from_secs(3 * 60 * 60),
            stale_stream: Duration::from_secs(90),
        }
    }
}

/// The registry of remote hosts and where their keys are kept.
pub struct RemoteHosts {
    path: PathBuf,
    credentials: Arc<dyn CredentialStore>,
    timing: RemoteTurnTiming,
    /// Serializes read-modify-write of the registry file.
    write: std::sync::Mutex<()>,
}

impl RemoteHosts {
    pub fn new(path: PathBuf, credentials: Arc<dyn CredentialStore>) -> Self {
        Self {
            path,
            credentials,
            timing: RemoteTurnTiming::default(),
            write: std::sync::Mutex::new(()),
        }
    }

    pub fn with_timing(mut self, timing: RemoteTurnTiming) -> Self {
        self.timing = timing;
        self
    }

    /// The registry of this profile, beside its Cloud settings, with keys in
    /// the OS keychain.
    pub fn of_this_profile() -> Self {
        let base =
            crate::cloud::CloudSettings::directory().unwrap_or_else(|_| settings::app_data_dir());
        Self::new(base.join(REGISTRY_FILE), Arc::new(KeychainCredentials))
    }

    pub fn timing(&self) -> RemoteTurnTiming {
        self.timing
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read(&self) -> Result<RegistryFile> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("Cannot read {}", self.path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(RegistryFile::default())
            }
            Err(error) => {
                Err(error).with_context(|| format!("Cannot read {}", self.path.display()))
            }
        }
    }

    /// Replaces the file atomically: a reader sees the old or the new
    /// registry, never a partial one.
    fn write_file(&self, file: &RegistryFile) -> Result<()> {
        let dir = self
            .path
            .parent()
            .context("The remote host registry has no directory")?;
        std::fs::create_dir_all(dir)?;
        let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut temporary, file)?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(&self.path)
            .map_err(|error| error.error)
            .with_context(|| format!("Cannot save {}", self.path.display()))?;
        Ok(())
    }

    fn modify<T>(&self, change: impl FnOnce(&mut RegistryFile) -> Result<T>) -> Result<T> {
        let _guard = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.read()?;
        let value = change(&mut file)?;
        self.write_file(&file)?;
        Ok(value)
    }

    pub fn list(&self) -> Result<Vec<RemoteHostRecord>> {
        Ok(self.read()?.hosts)
    }

    pub fn get(&self, id: RemoteHostId) -> Result<Option<RemoteHostRecord>> {
        Ok(self.list()?.into_iter().find(|host| host.id == id))
    }

    /// A host by its id or its name (names compare without case).
    pub fn find(&self, id_or_name: &str) -> Result<Option<RemoteHostRecord>> {
        let wanted = id_or_name.trim();
        let id = wanted
            .strip_prefix("host:")
            .unwrap_or(wanted)
            .parse::<RemoteHostId>()
            .ok();
        Ok(self
            .list()?
            .into_iter()
            .find(|host| Some(host.id) == id || host.name.trim().eq_ignore_ascii_case(wanted)))
    }

    fn key_identity(id: RemoteHostId) -> Result<CredentialIdentity> {
        CredentialIdentity::current(KEY_SERVICE, id.to_string())
    }

    /// Runs a keychain call off the async workers: the OS keychain blocks,
    /// and may wait for the person to allow access.
    async fn with_credentials<T: Send + 'static>(
        &self,
        call: impl FnOnce(&dyn CredentialStore) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let credentials = self.credentials.clone();
        tokio::task::spawn_blocking(move || call(credentials.as_ref())).await?
    }

    /// The host's API key.
    pub async fn key(&self, id: RemoteHostId) -> Result<String> {
        let identity = Self::key_identity(id)?;
        self.with_credentials(move |store| store.load(&identity))
            .await
            .context("The remote host has no API key; edit the connection to add one")
    }

    async fn save_key(&self, id: RemoteHostId, key: &str) -> Result<()> {
        let identity = Self::key_identity(id)?;
        let key = key.to_string();
        self.with_credentials(move |store| store.save(&identity, &key))
            .await
    }

    async fn delete_key(&self, id: RemoteHostId) -> Result<()> {
        let identity = Self::key_identity(id)?;
        self.with_credentials(move |store| store.delete(&identity))
            .await
    }

    fn api(&self, base_url: &str, key: &str) -> Result<HermesApi> {
        HermesApi::new(base_url, key, self.timing.stale_stream)
    }

    fn ssh(&self, host: &RemoteHostRecord) -> Result<ssh::Ssh> {
        ssh::Ssh::new(
            &host.base_url,
            host.ssh.clone().unwrap_or_default(),
            self.path
                .with_file_name("ssh-sessions")
                .join(host.id.to_string()),
        )
    }

    pub async fn connect(&self, host: &RemoteHostRecord) -> Result<HermesApi> {
        match host.protocol {
            RemoteHostProtocol::Ssh => Ok(HermesApi::Ssh(self.ssh(host)?)),
            RemoteHostProtocol::HermesApi => self.api(&host.base_url, &self.key(host.id).await?),
        }
    }

    pub async fn probe(&self, host: &RemoteHostRecord) -> RemoteHostProbe {
        let status = match self.connect(host).await {
            Ok(HermesApi::Ssh(ssh)) => return ssh.probe().await,
            Ok(api) => api.probe().await,
            Err(_) if host.protocol == RemoteHostProtocol::Ssh => RemoteHostStatus::Offline,
            Err(_) => RemoteHostStatus::NeedsAuth,
        };
        RemoteHostProbe {
            status,
            environment: None,
        }
    }

    pub async fn status(&self, host: &RemoteHostRecord) -> RemoteHostStatus {
        self.probe(host).await.status
    }

    pub async fn details(&self, host: &RemoteHostRecord) -> RemoteHostDetails {
        let probe = self.probe(host).await;
        RemoteHostDetails {
            host: host.with_status(probe.status),
            ssh: host.ssh.clone(),
            environment: probe.environment,
        }
    }

    pub async fn add_ssh(
        &self,
        name: &str,
        address: &str,
        options: SshOptions,
    ) -> Result<RemoteHostDetails> {
        let host = RemoteHostRecord {
            id: RemoteHostId::from_uuid(Uuid::new_v4()),
            name: valid_name(name)?,
            base_url: address.trim().to_string(),
            protocol: RemoteHostProtocol::Ssh,
            enabled: true,
            ssh: Some(options),
        };
        self.save_ssh(host, None).await
    }

    async fn save_ssh(
        &self,
        next: RemoteHostRecord,
        previous: Option<&RemoteHostRecord>,
    ) -> Result<RemoteHostDetails> {
        let probe = self.ssh(&next)?.probe().await;
        if previous.is_none_or(|old| old.base_url != next.base_url || old.ssh != next.ssh) {
            match probe.status {
                RemoteHostStatus::Connected => (),
                RemoteHostStatus::NeedsAuth => {
                    bail!("SSH authentication or host key verification failed")
                }
                _ => bail!("SSH could not reach the host or open the working directory"),
            }
        }
        self.modify(|file| {
            if file
                .hosts
                .iter()
                .any(|h| h.id != next.id && h.name.eq_ignore_ascii_case(&next.name))
            {
                bail!("Another remote host is already named {}", next.name);
            }
            if let Some(old) = previous {
                *file
                    .hosts
                    .iter_mut()
                    .find(|h| **h == *old)
                    .context("Remote host changed during probe")? = next.clone();
            } else {
                file.hosts.push(next.clone());
            }
            Ok(())
        })?;
        Ok(RemoteHostDetails {
            host: next.with_status(probe.status),
            ssh: next.ssh,
            environment: probe.environment,
        })
    }

    pub async fn update_details(
        &self,
        id: RemoteHostId,
        request: UpdateRemoteHostRequest,
    ) -> Result<RemoteHostDetails> {
        let current = self.get(id)?.context("No such remote host")?;
        if request
            .protocol
            .is_some_and(|protocol| protocol != current.protocol)
        {
            bail!("A host's protocol cannot be changed");
        }
        let update = request.host;
        if current.protocol == RemoteHostProtocol::HermesApi {
            if request.agent.is_some()
                || request.remote_dir.is_some()
                || request.identity_file.is_some()
            {
                bail!("SSH settings require an SSH host");
            }
            let host = self.update_http(current, update).await?;
            return Ok(RemoteHostDetails {
                host,
                ssh: None,
                environment: None,
            });
        }
        if update.key.is_some() {
            bail!("SSH hosts do not use an API key");
        }
        let mut next = current.clone();
        if let Some(name) = update.name {
            next.name = valid_name(&name)?;
        }
        if let Some(url) = update.base_url {
            next.base_url = url.trim().to_string();
        }
        if let Some(enabled) = update.enabled {
            next.enabled = enabled;
        }
        let options = next.ssh.get_or_insert_default();
        if let Some(agent) = request.agent {
            options.agent = agent;
        }
        if let Some(path) = request.remote_dir {
            options.remote_dir = Some(path).filter(|s| !s.is_empty());
        }
        if let Some(path) = request.identity_file {
            options.identity_file = Some(path).filter(|s| !s.is_empty());
        }
        self.save_ssh(next, Some(&current)).await
    }

    /// Every host with its status, probed concurrently.
    pub async fn list_with_status(&self) -> Result<Vec<RemoteHost>> {
        let hosts = self.list()?;
        let statuses = futures::future::join_all(hosts.iter().map(|host| self.status(host))).await;
        Ok(hosts
            .iter()
            .zip(statuses)
            .map(|(host, status)| host.with_status(status))
            .collect())
    }

    /// Adds a host after a probe with its key succeeded.
    pub async fn add(&self, name: &str, base_url: &str, key: &str) -> Result<RemoteHost> {
        let name = valid_name(name)?;
        let base_url = hermes_api::validate_base_url(base_url)?.to_string();
        let key = valid_key(key)?;
        self.ensure_unique_name(&name, None)?;
        require_connected(self.api(&base_url, key)?.probe().await)?;
        let host = RemoteHostRecord {
            id: RemoteHostId::from_uuid(Uuid::new_v4()),
            name,
            base_url,
            protocol: RemoteHostProtocol::HermesApi,
            enabled: true,
            ssh: None,
        };
        self.save_key(host.id, key).await?;
        let saved = self.modify(|file| {
            file.hosts.push(host.clone());
            Ok(())
        });
        if let Err(error) = saved {
            let _ = self.delete_key(host.id).await;
            return Err(error);
        }
        Ok(host.with_status(RemoteHostStatus::Connected))
    }

    /// Changes the fields present in `update`. A new address or key is probed
    /// before it is saved.
    pub async fn update(&self, id: RemoteHostId, update: UpdateRemoteHost) -> Result<RemoteHost> {
        Ok(self
            .update_details(
                id,
                UpdateRemoteHostRequest {
                    host: update,
                    ..Default::default()
                },
            )
            .await?
            .host)
    }

    async fn update_http(
        &self,
        current: RemoteHostRecord,
        update: UpdateRemoteHost,
    ) -> Result<RemoteHost> {
        let id = current.id;
        let mut next = current.clone();
        if let Some(name) = update.name.as_deref() {
            next.name = valid_name(name)?;
            self.ensure_unique_name(&next.name, Some(id))?;
        }
        if let Some(base_url) = update.base_url.as_deref() {
            next.base_url = hermes_api::validate_base_url(base_url)?.to_string();
        }
        if let Some(enabled) = update.enabled {
            next.enabled = enabled;
        }
        let new_key = update.key.as_deref().map(valid_key).transpose()?;
        let status = if new_key.is_some() || next.base_url != current.base_url {
            let key = match new_key {
                Some(key) => key.to_string(),
                None => self.key(id).await?,
            };
            let status = self.api(&next.base_url, &key)?.probe().await;
            require_connected(status)?;
            if new_key.is_some() {
                self.save_key(id, &key).await?;
            }
            status
        } else {
            self.status(&next).await
        };
        self.modify(|file| {
            let slot = file
                .hosts
                .iter_mut()
                .find(|host| host.id == id)
                .context("No such remote host")?;
            *slot = next.clone();
            Ok(())
        })?;
        Ok(next.with_status(status))
    }

    /// Removes the host and its key.
    pub async fn remove(&self, id: RemoteHostId) -> Result<()> {
        let removed = self.modify(|file| {
            let index = file
                .hosts
                .iter()
                .position(|h| h.id == id)
                .context("No such remote host")?;
            Ok(file.hosts.remove(index))
        })?;
        if removed.protocol == RemoteHostProtocol::HermesApi {
            self.delete_key(id).await?;
        }
        Ok(())
    }

    fn ensure_unique_name(&self, name: &str, except: Option<RemoteHostId>) -> Result<()> {
        if self
            .list()?
            .iter()
            .any(|host| Some(host.id) != except && host.name.eq_ignore_ascii_case(name))
        {
            bail!("Another remote host is already named {name}");
        }
        Ok(())
    }
}

fn valid_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        bail!("Enter a name for the remote host");
    }
    if matches!(name.to_ascii_lowercase().as_str(), "computer" | "cloud") {
        bail!("{name} names a built-in location; choose another name");
    }
    Ok(name.to_string())
}

fn valid_key(key: &str) -> Result<&str> {
    let key = key.trim();
    if key.is_empty() {
        bail!("Enter the host's API key");
    }
    Ok(key)
}

fn require_connected(status: RemoteHostStatus) -> Result<()> {
    match status {
        RemoteHostStatus::Connected => Ok(()),
        RemoteHostStatus::NeedsAuth => bail!("The remote host refused the API key"),
        RemoteHostStatus::Offline => {
            bail!("The remote host did not answer with the Hermes API at that address")
        }
        RemoteHostStatus::NeedsUpdate => {
            bail!("Update Hermes on the remote host to 0.23 or later (`hermes update`)")
        }
    }
}
