//! The [`DeviceLink`] of a running server, on the pairing and encryption
//! library.
//!
//! The device registry lives in one directory per server (next to its
//! database), and the host key is kept for that directory, so a second
//! server on another database pairs its own phones with its own key. On
//! macOS the host's private key is kept in the OS keychain ([`KeyStore`]);
//! elsewhere in a file readable by this user only. The key is made with the
//! first pairing offer, so a server that never pairs holds none. The
//! registry lives in memory behind one
//! read-write lock: checking a connection's standing takes the read side and
//! touches no file, while changes take the write side and are written through
//! to disk, so the listener and the routes make those off the async workers.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard},
    time::{SystemTime, UNIX_EPOCH},
};

use local_runtime::credentials::{CredentialIdentity, CredentialStore};
use mobile_link::{
    accept_auth, answer_hello, Context, Credential, Device, Error as LibraryError, Framer, HostKey,
    Kind, Offers, Registry, Scope,
};
use uuid::Uuid;

use super::{
    link::{
        Authenticated, DeviceGrant, DeviceLink, FrameKind, IssuedOffer, LinkError, OpenError,
        PairedDevice, Rejection, Responder, SecureChannel, SourceClass, Standing, TicketError,
    },
    listener::CLOSE_INVALID,
};

/// The host's X25519 key pair, where no keychain keeps it (and where it
/// was kept before the keychain did).
pub(crate) const HOST_KEY_FILE: &str = "e2ee-keypair.json";
/// The keychain service of host keys; the account names the directory.
const KEYCHAIN_SERVICE: &str = "chro-mobile-host-key";
/// Paired devices and unscanned offers.
pub(crate) const REGISTRY_FILE: &str = "devices.json";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// What an offer names the device until the phone reports its own name.
fn offer_device_name() -> String {
    format!("Mobile {}", chrono::Local::now().format("%-m/%-d/%Y"))
}

fn library_kind(kind: FrameKind) -> Kind {
    match kind {
        FrameKind::Text => Kind::Text,
        FrameKind::Binary => Kind::Binary,
    }
}

fn credential(grant: &DeviceGrant) -> Credential {
    Credential::for_token(&grant.device_id.to_string(), grant.revision, &grant.token)
}

/// Where the host's private key is kept.
#[derive(Clone)]
pub(crate) enum KeyStore {
    /// The OS keychain. A key file left from before is moved into it and
    /// then removed. Production uses it on macOS only.
    #[cfg_attr(all(not(target_os = "macos"), not(test)), allow(dead_code))]
    Keychain(Arc<dyn CredentialStore>),
    /// [`HOST_KEY_FILE`] beside the registry, readable by this user only.
    /// Production uses it where there is no keychain to trust with it.
    #[cfg_attr(all(target_os = "macos", not(test)), allow(dead_code))]
    File,
}

impl KeyStore {
    /// The keychain on macOS, the key file elsewhere.
    pub(crate) fn platform() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::Keychain(Arc::new(local_runtime::credentials::KeychainCredentials))
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self::File
        }
    }

    /// The key kept for `dir`, or none before the first offer. A key that
    /// exists but cannot be read is an error, never replaced: a new key would
    /// unpair every phone.
    fn load(&self, dir: &Path) -> Result<Option<HostKey>, LinkError> {
        let file = dir.join(HOST_KEY_FILE);
        let from_file = || {
            HostKey::load_if_present(&file)
                .map_err(|err| LinkError(format!("host key {}: {err}", file.display())))
        };
        let Self::Keychain(store) = self else {
            return from_file();
        };
        let identity = keychain_identity(dir)?;
        let kept = match store.load(&identity) {
            Ok(secret) => Some(HostKey::import_secret(&secret).map_err(|err| {
                LinkError(format!("the host key in the keychain is unreadable: {err}"))
            })?),
            Err(err) if is_absent(&err) => None,
            Err(err) => {
                return Err(LinkError(format!(
                    "could not read the host key from the keychain: {err:#}"
                )))
            }
        };
        let remove_file = || {
            std::fs::remove_file(&file)
                .map_err(|err| LinkError(format!("could not remove {}: {err}", file.display())))
        };
        match (kept, from_file()?) {
            (kept, None) => Ok(kept),
            (None, Some(key)) => {
                store
                    .save(&identity, &key.export_secret())
                    .map_err(|err| keychain_error("move the host key into", err))?;
                let moved = store
                    .load(&identity)
                    .ok()
                    .and_then(|secret| HostKey::import_secret(&secret).ok());
                if moved.map(|moved| moved.public_key()) != Some(key.public_key()) {
                    return Err(LinkError(
                        "the keychain did not keep the host key; the key file stays".into(),
                    ));
                }
                remove_file()?;
                Ok(Some(key))
            }
            (Some(kept), Some(key)) if kept.public_key() == key.public_key() => {
                remove_file()?;
                Ok(Some(kept))
            }
            (Some(_), Some(_)) => Err(LinkError(format!(
                "the host key in the keychain differs from {}; remove one to choose",
                file.display()
            ))),
        }
    }

    /// Make and keep the key of `dir`.
    fn create(&self, dir: &Path) -> Result<HostKey, LinkError> {
        let key = HostKey::generate();
        match self {
            Self::File => {
                let file = dir.join(HOST_KEY_FILE);
                key.persist(&file)
                    .map_err(|err| LinkError(format!("host key {}: {err}", file.display())))?;
            }
            Self::Keychain(store) => store
                .save(&keychain_identity(dir)?, &key.export_secret())
                .map_err(|err| keychain_error("save the host key in", err))?,
        }
        Ok(key)
    }
}

/// The keychain item of the host key for `dir`: scoped to this build and
/// profile like the app's other secrets, its account the directory's path
/// digest, so each database keeps its own key.
fn keychain_identity(dir: &Path) -> Result<CredentialIdentity, LinkError> {
    use sha2::{Digest, Sha256};
    let absolute = std::path::absolute(dir)
        .map_err(|err| LinkError(format!("pairing directory {}: {err}", dir.display())))?;
    let account = format!(
        "{:x}",
        Sha256::digest(absolute.as_os_str().as_encoded_bytes())
    );
    CredentialIdentity::current(KEYCHAIN_SERVICE, account)
        .map_err(|err| LinkError(format!("keychain item of the host key: {err:#}")))
}

/// The keychain has no item, as opposed to an item it could not read.
fn is_absent(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<keyring::Error>(),
        Some(keyring::Error::NoEntry)
    )
}

fn keychain_error(action: &str, err: anyhow::Error) -> LinkError {
    LinkError(format!("could not {action} the keychain: {err:#}"))
}

struct Store {
    registry: Registry,
    offers: Offers,
    /// None until the first offer makes it.
    host: Option<HostKey>,
}

#[derive(Clone)]
pub(crate) struct DiskLink {
    dir: PathBuf,
    keys: KeyStore,
    store: Arc<RwLock<Store>>,
}

impl DiskLink {
    /// Load the registry in `dir` and the host key kept for it, if any.
    pub(crate) fn open(dir: &Path, keys: KeyStore) -> Result<Self, LinkError> {
        let host = keys.load(dir)?;
        let registry_path = dir.join(REGISTRY_FILE);
        let registry = Registry::open(&registry_path).map_err(|err| {
            LinkError(format!(
                "device registry {}: {err}",
                registry_path.display()
            ))
        })?;
        Ok(Self {
            dir: dir.to_owned(),
            keys,
            store: Arc::new(RwLock::new(Store {
                registry,
                offers: Offers::default(),
                host,
            })),
        })
    }

    #[cfg(test)]
    pub(crate) fn public_key(&self) -> [u8; 32] {
        self.read()
            .host
            .as_ref()
            .expect("an offer made the host key")
            .public_key()
    }

    fn read(&self) -> RwLockReadGuard<'_, Store> {
        self.store.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, Store> {
        write(&self.store)
    }
}

fn write(store: &RwLock<Store>) -> RwLockWriteGuard<'_, Store> {
    store.write().unwrap_or_else(PoisonError::into_inner)
}

/// The wire code and message of a refused ticket exchange.
fn ticket_error(err: LibraryError) -> TicketError {
    let (code, message) = match err {
        // The connection's credential no longer holds: its row is gone or
        // was rotated under it.
        LibraryError::Protocol("device_revoked") => {
            ("device_not_found", "this device is no longer paired")
        }
        LibraryError::Protocol("invalid_argument") => (
            "invalid_argument",
            "deviceToken must be 48 to 128 lowercase hex characters",
        ),
        LibraryError::Protocol("not_a_ticket") => (
            "not_a_ticket",
            "only a connection opened with the QR ticket can exchange it",
        ),
        LibraryError::Protocol("ticket_window_closed") => (
            "ticket_window_closed",
            "the ticket can only be exchanged within 10 minutes of its first use",
        ),
        LibraryError::Protocol("ticket_exchange_pending") => (
            "ticket_exchange_pending",
            "the ticket is already being exchanged for another token",
        ),
        LibraryError::Protocol("device_token_in_use") => (
            "device_token_in_use",
            "that token belongs to another device",
        ),
        other => {
            return TicketError {
                code: "internal",
                message: other.to_string(),
            }
        }
    };
    TicketError {
        code,
        message: message.to_string(),
    }
}

fn registry_error(err: LibraryError) -> LinkError {
    LinkError(err.to_string())
}

impl DeviceLink for DiskLink {
    fn responder(&self) -> Box<dyn Responder> {
        Box::new(Handshake {
            host: self.read().host.clone(),
            store: Arc::clone(&self.store),
            framer: None,
        })
    }

    fn standing(&self, grant: &DeviceGrant) -> Standing {
        match self.read().registry.check(&credential(grant), now_ms()) {
            Ok(()) => Standing::Active,
            Err(LibraryError::Protocol(_)) => Standing::Revoked,
            Err(err) => {
                // Fail closed: a registry that cannot be read admits nobody.
                tracing::warn!(device = %grant.device_id, error = %err, "could not read the device registry");
                Standing::Revoked
            }
        }
    }

    fn exchange_ticket(&self, grant: &DeviceGrant, new_token: &str) -> Result<Uuid, TicketError> {
        let device_id = self
            .write()
            .registry
            .exchange_ticket(&credential(grant), new_token, now_ms())
            .map_err(ticket_error)?;
        Uuid::parse_str(&device_id).map_err(|err| TicketError {
            code: "internal",
            message: format!("the registry holds a malformed device id: {err}"),
        })
    }

    fn issue_offer(
        &self,
        endpoint: &str,
        scopes: &[Scope],
        rotate: bool,
    ) -> Result<IssuedOffer, LinkError> {
        let mut store = self.write();
        let Store {
            registry,
            offers,
            host,
        } = &mut *store;
        let host = match host {
            Some(host) => host,
            None => host.insert(self.keys.create(&self.dir)?),
        };
        let issued = offers
            .issue(
                registry,
                host,
                endpoint,
                &offer_device_name(),
                scopes,
                now_ms(),
                rotate,
            )
            .map_err(registry_error)?;
        Ok(IssuedOffer {
            pairing_url: issued.pairing_url,
            qr_svg: issued.qr_svg,
            expires_at: issued.expires_at,
        })
    }

    fn devices(&self) -> Result<Vec<PairedDevice>, LinkError> {
        Ok(self
            .read()
            .registry
            .devices()
            .iter()
            .filter_map(paired_device)
            .collect())
    }

    fn revoke(&self, device_id: Uuid) -> Result<bool, LinkError> {
        self.write()
            .registry
            .revoke(&device_id.to_string())
            .map_err(registry_error)
    }
}

/// A row as the desktop lists it: only devices that authenticated at least
/// once, so unscanned offers stay out of the list.
fn paired_device(row: &Device) -> Option<PairedDevice> {
    let last_seen_at = row.last_seen_at?;
    let id = match Uuid::parse_str(&row.id) {
        Ok(id) => id,
        Err(err) => {
            tracing::warn!(id = %row.id, error = %err, "skipping a device row with a malformed id");
            return None;
        }
    };
    Some(PairedDevice {
        id,
        name: row.name.clone(),
        paired_at: row.paired_at,
        last_seen_at: Some(last_seen_at),
        last_source: row.last_source.as_deref().and_then(SourceClass::parse),
        scopes: row.scopes(),
    })
}

struct Handshake {
    /// None before the first offer: nobody can be paired yet.
    host: Option<HostKey>,
    store: Arc<RwLock<Store>>,
    framer: Option<Framer>,
}

impl Responder for Handshake {
    fn hello(&mut self, hello: &str) -> Result<String, Rejection> {
        let invalid = || Rejection::new(CLOSE_INVALID, "Invalid handshake message");
        let host = self.host.as_ref().ok_or_else(invalid)?;
        let (ready, framer) =
            answer_hello(host, &Context::direct(), hello).map_err(|_| invalid())?;
        self.framer = Some(framer);
        Ok(ready)
    }

    fn authenticate(
        self: Box<Self>,
        frame: &[u8],
        source: SourceClass,
    ) -> Result<Authenticated, Rejection> {
        let Some(mut framer) = self.framer else {
            return Err(Rejection::new(CLOSE_INVALID, "Invalid handshake message"));
        };
        let mut store = write(&self.store);
        let accepted =
            accept_auth(&mut framer, frame, now_ms(), &mut store.registry).map_err(|refusal| {
                let close = refusal.error.close();
                Rejection {
                    sealed_reply: Some(refusal.sealed_reply),
                    close_code: close.code,
                    close_reason: close.reason.to_string(),
                }
            })?;
        tracing::info!(
            version = framer.version().number(),
            "mobile handshake authenticated"
        );
        let credential = accepted.credential;
        if let Err(err) = store
            .registry
            .record_source(&credential, source.as_str(), now_ms())
        {
            tracing::warn!(device = %credential.device_id, error = %err, "could not record where a phone connected from");
        }
        let row = store
            .registry
            .devices()
            .iter()
            .find(|row| row.id == credential.device_id);
        let is_ticket = row.is_some_and(Device::is_ticket);
        let scopes = row.map(Device::scopes).unwrap_or_default();
        drop(store);
        let device_id = Uuid::parse_str(&credential.device_id)
            .map_err(|_| Rejection::new(CLOSE_INVALID, "Device registry unavailable"))?;
        Ok(Authenticated {
            channel: Box::new(Channel(framer)),
            grant: DeviceGrant {
                device_id,
                token: accepted.device_token,
                revision: credential.revision,
                is_ticket,
                scopes,
            },
            sealed_reply: accepted.sealed_reply,
        })
    }
}

struct Channel(Framer);

impl SecureChannel for Channel {
    fn open(&mut self, kind: FrameKind, frame: &[u8]) -> Result<Vec<u8>, OpenError> {
        self.0
            .open(library_kind(kind), frame)
            .map_err(|err| OpenError(err.to_string()))
    }

    fn seal(&mut self, kind: FrameKind, payload: &[u8]) -> Vec<u8> {
        self.0
            .seal(library_kind(kind), payload)
            .expect("a 64-bit frame counter outlasts any connection")
    }
}
