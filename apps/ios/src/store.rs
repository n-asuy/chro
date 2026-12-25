//! What the phone remembers about paired desktops. Host rows hold no
//! secrets and live in the app's defaults (`chro.hosts`); device tokens live
//! only in the token store (the Keychain on iOS) under the same host id.
//!
//! Both formats are the ones the app's earlier releases wrote, so pairings
//! survive an update.
use mobile_link::client::{LinkHost, ProposalStore};
use mobile_link::Endpoint;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "ios")]
mod apple;
#[cfg(target_os = "ios")]
pub use apple::{KeychainTokenStore, UserDefaults};

pub const HOSTS_KEY: &str = "chro.hosts";
/// The token-store account holding the pending pairing proposal.
pub const PROPOSAL_ACCOUNT: &str = "pairing-proposal";

/// Seconds between the Unix epoch and 2001-01-01, the reference date of
/// Foundation's default `Date` encoding.
const REFERENCE_DATE_OFFSET: f64 = 978_307_200.0;

/// A paired desktop as the phone remembers it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostRecord {
    pub id: String,
    pub name: String,
    #[serde(with = "endpoint_text")]
    pub endpoint: Endpoint,
    /// The pinned X25519 key, standard base64 with padding.
    pub public_key_b64: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "reference_date"
    )]
    pub last_connected: Option<SystemTime>,
    /// `machineName` from the last `status.get`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_name: Option<String>,
}

impl HostRecord {
    pub fn public_key(&self) -> Option<[u8; 32]> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let bytes = STANDARD.decode(&self.public_key_b64).ok()?;
        if STANDARD.encode(&bytes) != self.public_key_b64 {
            return None;
        }
        bytes.try_into().ok()
    }

    /// What a message calls this desktop: its machine's name in place of a
    /// generated `Host N`.
    pub fn display_name(&self) -> &str {
        let generated = self
            .name
            .strip_prefix("Host ")
            .is_some_and(|n| n.parse::<u32>().is_ok());
        match &self.machine_name {
            Some(machine) if generated => machine,
            _ => &self.name,
        }
    }

    /// Where and to whom the link connects.
    pub fn link_host(&self) -> Option<LinkHost> {
        Some(LinkHost::direct(self.endpoint.clone(), self.public_key()?))
    }
}

mod endpoint_text {
    use mobile_link::Endpoint;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(endpoint: &Endpoint, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&endpoint.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Endpoint, D::Error> {
        let text = String::deserialize(d)?;
        Endpoint::parse(&text).ok_or_else(|| serde::de::Error::custom("endpoint"))
    }
}

mod reference_date {
    use super::REFERENCE_DATE_OFFSET;
    use serde::{Deserialize, Deserializer, Serializer};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    pub fn serialize<S: Serializer>(date: &Option<SystemTime>, s: S) -> Result<S::Ok, S::Error> {
        let date = date.expect("skipped when absent");
        let unix = date
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        s.serialize_f64(unix - REFERENCE_DATE_OFFSET)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<SystemTime>, D::Error> {
        let seconds = f64::deserialize(d)? + REFERENCE_DATE_OFFSET;
        Ok((seconds >= 0.0).then(|| UNIX_EPOCH + Duration::from_secs_f64(seconds)))
    }
}

/// A key-value store of bytes: the app's `UserDefaults` on iOS.
pub trait Defaults: Send + Sync {
    fn data(&self, key: &str) -> Option<Vec<u8>>;
    fn set_data(&self, key: &str, value: &[u8]);
    fn string(&self, key: &str) -> Option<String>;
    /// `None` removes the value.
    fn set_string(&self, key: &str, value: Option<&str>);
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CredentialError {
    /// The device is locked; tokens are readable again after unlock.
    #[error("the device is locked")]
    TemporarilyUnavailable,
    #[error("keychain error {0}")]
    Keychain(i32),
    #[error("{0}")]
    Io(String),
}

/// Where device tokens live. Tokens never go to defaults or logs.
pub trait TokenStore: Send + Sync {
    fn token(&self, host_id: &str) -> Result<Option<String>, CredentialError>;
    fn set_token(&self, token: &str, host_id: &str) -> Result<(), CredentialError>;
    fn remove_token(&self, host_id: &str) -> Result<(), CredentialError>;
}

/// The paired-host list, matched by public key.
pub struct HostStore {
    defaults: Arc<dyn Defaults>,
    lock: Mutex<()>,
}

impl HostStore {
    pub fn new(defaults: Arc<dyn Defaults>) -> Self {
        Self {
            defaults,
            lock: Mutex::new(()),
        }
    }

    /// Readable rows in stored order. Unreadable rows are skipped, and rows
    /// that carry a token are dropped: tokens belong to the token store only.
    pub fn hosts(&self) -> Vec<HostRecord> {
        let _guard = self.lock.lock().unwrap();
        self.load()
    }

    pub fn host(&self, id: &str) -> Option<HostRecord> {
        self.hosts().into_iter().find(|h| h.id == id)
    }

    pub fn host_with_key(&self, public_key_b64: &str) -> Option<HostRecord> {
        self.hosts()
            .into_iter()
            .find(|h| h.public_key_b64 == public_key_b64)
    }

    /// "Host N" with the smallest N no row uses.
    pub fn next_host_name(&self) -> String {
        let used: Vec<String> = self.hosts().into_iter().map(|h| h.name).collect();
        (1..)
            .map(|n| format!("Host {n}"))
            .find(|name| !used.contains(name))
            .expect("some number is free")
    }

    /// Saves a pairing. A row with the same public key is updated in place
    /// (its id and name are kept); further rows with that key are removed and
    /// their ids returned so their tokens can be deleted.
    pub fn upsert(&self, host: HostRecord) -> (HostRecord, Vec<String>) {
        let _guard = self.lock.lock().unwrap();
        let mut rows = self.load();
        let matches: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.public_key_b64 == host.public_key_b64)
            .map(|(i, _)| i)
            .collect();
        let (saved, replaced) = match matches.split_first() {
            Some((&first, rest)) => {
                let row = &mut rows[first];
                row.endpoint = host.endpoint;
                row.last_connected = host.last_connected;
                if host.machine_name.is_some() {
                    row.machine_name = host.machine_name;
                }
                let saved = row.clone();
                let replaced: Vec<String> = rest.iter().map(|&i| rows[i].id.clone()).collect();
                rows.retain(|r| !replaced.contains(&r.id));
                (saved, replaced)
            }
            None => {
                rows.push(host.clone());
                (host, Vec::new())
            }
        };
        self.store(&rows);
        (saved, replaced)
    }

    pub fn mark_connected(&self, id: &str, at: SystemTime, machine_name: Option<String>) {
        let _guard = self.lock.lock().unwrap();
        let mut rows = self.load();
        if let Some(row) = rows.iter_mut().find(|r| r.id == id) {
            row.last_connected = Some(at);
            if machine_name.is_some() {
                row.machine_name = machine_name;
            }
            self.store(&rows);
        }
    }

    pub fn rename(&self, id: &str, name: &str) {
        let _guard = self.lock.lock().unwrap();
        let mut rows = self.load();
        if let Some(row) = rows.iter_mut().find(|r| r.id == id) {
            row.name = name.to_owned();
            self.store(&rows);
        }
    }

    pub fn remove(&self, id: &str) {
        let _guard = self.lock.lock().unwrap();
        let mut rows = self.load();
        rows.retain(|r| r.id != id);
        self.store(&rows);
    }

    fn load(&self) -> Vec<HostRecord> {
        let Some(data) = self.defaults.data(HOSTS_KEY) else {
            return Vec::new();
        };
        let Ok(Value::Array(items)) = serde_json::from_slice(&data) else {
            return Vec::new();
        };
        items
            .into_iter()
            .filter(|item| item.get("deviceToken").is_none())
            .filter_map(|item| serde_json::from_value::<HostRecord>(item).ok())
            .filter(|host| host.public_key().is_some())
            .collect()
    }

    fn store(&self, rows: &[HostRecord]) {
        let data = serde_json::to_vec(rows).expect("host rows serialize");
        self.defaults.set_data(HOSTS_KEY, &data);
    }
}

/// Saves a completed pairing: the token under the host's id, then the row.
/// Re-pairing a known desktop keeps its row and name.
pub fn save_pairing(
    hosts: &HostStore,
    tokens: &dyn TokenStore,
    offer: &mobile_link::Offer,
    paired: &mobile_link::client::Paired,
    now: SystemTime,
) -> Result<HostRecord, CredentialError> {
    let key = offer.public_key_b64();
    let existing = hosts.host_with_key(&key);
    let id = existing.as_ref().map(|h| h.id.clone()).unwrap_or_else(|| {
        let ms = now
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        format!("host-{ms}")
    });
    tokens.set_token(&paired.token, &id)?;
    let candidate = HostRecord {
        id,
        name: existing
            .map(|h| h.name)
            .unwrap_or_else(|| hosts.next_host_name()),
        endpoint: offer.endpoint.clone(),
        public_key_b64: key,
        last_connected: Some(now),
        machine_name: paired.machine_name.clone(),
    };
    let (saved, replaced) = hosts.upsert(candidate);
    for id in replaced {
        let _ = tokens.remove_token(&id);
    }
    Ok(saved)
}

/// The pending pairing proposal, kept in the token store.
pub struct TokenProposals(pub Arc<dyn TokenStore>);

impl ProposalStore for TokenProposals {
    fn load(&self) -> Result<Option<String>, String> {
        self.0.token(PROPOSAL_ACCOUNT).map_err(|e| e.to_string())
    }
    fn store(&self, value: &str) -> Result<(), String> {
        self.0
            .set_token(value, PROPOSAL_ACCOUNT)
            .map_err(|e| e.to_string())
    }
    fn clear(&self) {
        let _ = self.0.remove_token(PROPOSAL_ACCOUNT);
    }
}

/// Defaults in memory.
#[derive(Default)]
pub struct MemoryDefaults(Mutex<std::collections::HashMap<String, Vec<u8>>>);

impl Defaults for MemoryDefaults {
    fn data(&self, key: &str) -> Option<Vec<u8>> {
        self.0.lock().unwrap().get(key).cloned()
    }
    fn set_data(&self, key: &str, value: &[u8]) {
        self.0
            .lock()
            .unwrap()
            .insert(key.to_owned(), value.to_vec());
    }
    fn string(&self, key: &str) -> Option<String> {
        self.data(key).and_then(|d| String::from_utf8(d).ok())
    }
    fn set_string(&self, key: &str, value: Option<&str>) {
        let mut map = self.0.lock().unwrap();
        match value {
            Some(v) => map.insert(key.to_owned(), v.as_bytes().to_vec()),
            None => map.remove(key),
        };
    }
}

/// Tokens in memory.
#[derive(Default)]
pub struct MemoryTokenStore(Mutex<std::collections::BTreeMap<String, String>>);

impl MemoryTokenStore {
    pub fn accounts(&self) -> Vec<String> {
        self.0.lock().unwrap().keys().cloned().collect()
    }
}

impl TokenStore for MemoryTokenStore {
    fn token(&self, host_id: &str) -> Result<Option<String>, CredentialError> {
        Ok(self.0.lock().unwrap().get(host_id).cloned())
    }
    fn set_token(&self, token: &str, host_id: &str) -> Result<(), CredentialError> {
        self.0
            .lock()
            .unwrap()
            .insert(host_id.to_owned(), token.to_owned());
        Ok(())
    }
    fn remove_token(&self, host_id: &str) -> Result<(), CredentialError> {
        self.0.lock().unwrap().remove(host_id);
        Ok(())
    }
}

/// Defaults and tokens as files in one private directory: the macOS
/// development window's stand-in for `UserDefaults` and the Keychain.
pub struct DirectoryStore {
    dir: std::path::PathBuf,
}

impl DirectoryStore {
    pub fn open(dir: impl Into<std::path::PathBuf>) -> std::io::Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self { dir })
    }

    fn path(&self, kind: &str, key: &str) -> std::path::PathBuf {
        let safe: String = key
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.dir.join(format!("{kind}.{safe}"))
    }

    fn write(&self, path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(tmp, path)
    }
}

impl Defaults for DirectoryStore {
    fn data(&self, key: &str) -> Option<Vec<u8>> {
        std::fs::read(self.path("defaults", key)).ok()
    }
    fn set_data(&self, key: &str, value: &[u8]) {
        if let Err(e) = self.write(&self.path("defaults", key), value) {
            tracing::error!(key, error = %e, "could not write defaults");
        }
    }
    fn string(&self, key: &str) -> Option<String> {
        self.data(key).and_then(|d| String::from_utf8(d).ok())
    }
    fn set_string(&self, key: &str, value: Option<&str>) {
        match value {
            Some(v) => self.set_data(key, v.as_bytes()),
            None => {
                let _ = std::fs::remove_file(self.path("defaults", key));
            }
        }
    }
}

impl TokenStore for DirectoryStore {
    fn token(&self, host_id: &str) -> Result<Option<String>, CredentialError> {
        match std::fs::read_to_string(self.path("token", host_id)) {
            Ok(token) => Ok(Some(token)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(CredentialError::Io(e.to_string())),
        }
    }
    fn set_token(&self, token: &str, host_id: &str) -> Result<(), CredentialError> {
        self.write(&self.path("token", host_id), token.as_bytes())
            .map_err(|e| CredentialError::Io(e.to_string()))
    }
    fn remove_token(&self, host_id: &str) -> Result<(), CredentialError> {
        match std::fs::remove_file(self.path("token", host_id)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(CredentialError::Io(e.to_string()))
            }
            _ => Ok(()),
        }
    }
}

pub fn unix_time(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine};
    use serde_json::json;

    fn host(id: &str, key: u8, name: &str) -> HostRecord {
        HostRecord {
            id: id.into(),
            name: name.into(),
            endpoint: Endpoint::parse("ws://192.168.1.23:6768").unwrap(),
            public_key_b64: STANDARD.encode([key; 32]),
            last_connected: None,
            machine_name: None,
        }
    }

    fn store() -> (Arc<MemoryDefaults>, HostStore) {
        let defaults = Arc::new(MemoryDefaults::default());
        (defaults.clone(), HostStore::new(defaults))
    }

    #[test]
    fn empty_by_default_and_rows_round_trip_without_tokens() {
        let (defaults, store) = store();
        assert!(store.hosts().is_empty());
        let a = host("host-1", 1, "Host 1");
        store.upsert(a.clone());
        assert_eq!(store.hosts(), [a]);
        let text = String::from_utf8(defaults.data(HOSTS_KEY).unwrap()).unwrap();
        assert!(!text.contains("deviceToken"));
    }

    #[test]
    fn a_generated_name_gives_way_to_the_machines_and_a_chosen_one_does_not() {
        let mut desk = host("host-1", 1, "Host 1");
        assert_eq!(desk.display_name(), "Host 1");
        desk.machine_name = Some("MacBook Pro".into());
        assert_eq!(desk.display_name(), "MacBook Pro");
        desk.name = "Studio".into();
        assert_eq!(desk.display_name(), "Studio");
    }

    #[test]
    fn reads_rows_earlier_releases_wrote() {
        let (defaults, store) = store();
        // Foundation's JSONEncoder: URL as text, Date as seconds since 2001, nil omitted.
        let written = format!(
            r#"[{{"id":"host-1732000000000","name":"Studio","endpoint":"ws:\/\/mac.tail1234.ts.net:7443","publicKeyB64":"{}","lastConnected":754000000.5,"machineName":"studio-mac"}},{{"id":"host-2","name":"Host 2","endpoint":"ws:\/\/10.0.0.2:6768","publicKeyB64":"{}"}}]"#,
            STANDARD.encode([7u8; 32]),
            STANDARD.encode([8u8; 32]),
        );
        defaults.set_data(HOSTS_KEY, written.as_bytes());
        let hosts = store.hosts();
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].endpoint.host, "mac.tail1234.ts.net");
        assert_eq!(hosts[0].endpoint.port, 7443);
        let unix = hosts[0]
            .last_connected
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs_f64();
        assert!((unix - 1_732_307_200.5).abs() < 1e-3);
        assert_eq!(hosts[1].last_connected, None);
        // And writes them back in the same shape.
        store.mark_connected("host-2", unix_time(1_900_000_000), None);
        let raw: Value = serde_json::from_slice(&defaults.data(HOSTS_KEY).unwrap()).unwrap();
        assert_eq!(
            raw[1]["lastConnected"],
            json!(1_900_000_000.0 - 978_307_200.0)
        );
        assert_eq!(raw[0]["endpoint"], "ws://mac.tail1234.ts.net:7443");
    }

    #[test]
    fn upsert_by_the_same_public_key_keeps_id_and_name() {
        let (_, store) = store();
        store.upsert(host("host-1", 1, "Studio"));
        store.upsert(host("host-2", 2, "Host 2"));
        let mut again = host("host-9", 1, "Host 3");
        again.endpoint = Endpoint::parse("ws://10.0.0.99:6768").unwrap();
        let (saved, replaced) = store.upsert(again);
        assert_eq!(saved.id, "host-1");
        assert_eq!(saved.name, "Studio");
        assert_eq!(saved.endpoint.to_string(), "ws://10.0.0.99:6768");
        assert!(replaced.is_empty());
        let ids: Vec<String> = store.hosts().into_iter().map(|h| h.id).collect();
        assert_eq!(ids, ["host-1", "host-2"]);
    }

    #[test]
    fn duplicate_rows_of_one_key_collapse_and_report_the_dropped() {
        let (defaults, store) = store();
        let rows = vec![
            host("host-1", 1, "A"),
            host("host-2", 1, "B"),
            host("host-3", 3, "C"),
        ];
        defaults.set_data(HOSTS_KEY, &serde_json::to_vec(&rows).unwrap());
        let (saved, replaced) = store.upsert(host("host-new", 1, "D"));
        assert_eq!(saved.id, "host-1");
        assert_eq!(saved.name, "A");
        assert_eq!(replaced, ["host-2"]);
        let ids: Vec<String> = store.hosts().into_iter().map(|h| h.id).collect();
        assert_eq!(ids, ["host-1", "host-3"]);
    }

    #[test]
    fn next_name_is_the_smallest_free_number() {
        let (_, store) = store();
        assert_eq!(store.next_host_name(), "Host 1");
        store.upsert(host("a", 1, "Host 1"));
        store.upsert(host("b", 2, "Host 3"));
        assert_eq!(store.next_host_name(), "Host 2");
    }

    #[test]
    fn unreadable_rows_and_rows_with_a_token_are_skipped() {
        let (defaults, store) = store();
        let good = serde_json::to_value(host("a", 1, "Host 1")).unwrap();
        let mut leaked = serde_json::to_value(host("b", 2, "Host 2")).unwrap();
        leaked["deviceToken"] = json!("secret");
        let bad_key = json!({"id": "c", "name": "x", "endpoint": "ws://h", "publicKeyB64": "AAAA"});
        let rows = json!([good, {"id": "broken"}, 42, leaked, bad_key]);
        defaults.set_data(HOSTS_KEY, rows.to_string().as_bytes());
        let ids: Vec<String> = store.hosts().into_iter().map(|h| h.id).collect();
        assert_eq!(ids, ["a"]);
    }

    #[test]
    fn remove_rename_and_mark_connected() {
        let (_, store) = store();
        store.upsert(host("a", 1, "Host 1"));
        store.upsert(host("b", 2, "Host 2"));
        store.rename("b", "Studio");
        store.mark_connected("b", unix_time(1_900_000_000), Some("studio".into()));
        store.remove("a");
        let hosts = store.hosts();
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].name, "Studio");
        assert_eq!(hosts[0].last_connected, Some(unix_time(1_900_000_000)));
        assert_eq!(hosts[0].machine_name.as_deref(), Some("studio"));
    }

    #[test]
    fn saving_a_pairing_stores_the_token_and_reuses_a_known_row() {
        let (_, hosts) = store();
        let tokens = MemoryTokenStore::default();
        let offer = mobile_link::Offer {
            endpoint: Endpoint::parse("ws://10.0.0.2:6768").unwrap(),
            device_token: "ticket".into(),
            public_key: [5; 32],
            paired_device_id: None,
            scope: None,
        };
        let paired = mobile_link::client::Paired {
            token: "own".into(),
            machine_name: Some("desk".into()),
        };
        let first =
            save_pairing(&hosts, &tokens, &offer, &paired, unix_time(1_800_000_000)).unwrap();
        assert_eq!(first.id, "host-1800000000000");
        assert_eq!(first.name, "Host 1");
        assert_eq!(tokens.token(&first.id).unwrap().as_deref(), Some("own"));
        hosts.rename(&first.id, "Studio");
        let again = mobile_link::client::Paired {
            token: "newer".into(),
            machine_name: None,
        };
        let second =
            save_pairing(&hosts, &tokens, &offer, &again, unix_time(1_800_000_100)).unwrap();
        assert_eq!(second.id, first.id);
        assert_eq!(second.name, "Studio");
        assert_eq!(second.machine_name.as_deref(), Some("desk"));
        assert_eq!(tokens.token(&first.id).unwrap().as_deref(), Some("newer"));
        assert_eq!(tokens.accounts(), [first.id]);
    }

    #[test]
    fn the_directory_store_keeps_tokens_and_defaults_in_private_files() {
        let dir = std::env::temp_dir().join(format!("chro-ios-store-{}", rand_suffix()));
        let store = DirectoryStore::open(&dir).unwrap();
        assert_eq!(store.token("h1").unwrap(), None);
        store.set_token("t1", "h1").unwrap();
        assert_eq!(store.token("h1").unwrap().as_deref(), Some("t1"));
        store.remove_token("h1").unwrap();
        store.remove_token("h1").unwrap();
        assert_eq!(store.token("h1").unwrap(), None);
        store.set_data(HOSTS_KEY, b"[]");
        assert_eq!(store.data(HOSTS_KEY).as_deref(), Some(&b"[]"[..]));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn rand_suffix() -> u128 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    }
}
