//! Per-machine beta switches, deliberately separate from the backend's
//! config and database, in the host's storage under [`BETA_FEATURES_KEY`].
//! Every window of the process reads the same copy.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui::{App, Global};
use serde::{Deserialize, Serialize};
use ui_core::host::{Storage, StoredValue};

use crate::stored_document::StoredDocument;

pub const BETA_FEATURES_KEY: &str = "beta-features/v1";

pub const OPT_INS: &str = "chro:beta-features-on";
pub const OPT_OUTS: &str = "chro:beta-features-off";

/// Betas that stay off until the person turns them on; every other beta is
/// on until turned off. The server reads the same opt-in list for the ones it
/// gates (`cloud_sessions`, `remote_hosts`).
const OPT_IN_KEYS: [&str; 3] = ["edge_toolbar", "cloud_sessions", "remote_hosts"];

fn opt_in(key: &str) -> bool {
    OPT_IN_KEYS.contains(&key)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Switches {
    #[serde(flatten)]
    values: BTreeMap<String, serde_json::Value>,
}

impl Switches {
    fn keys(&self, key: &str) -> BTreeSet<&str> {
        self.values
            .get(key)
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .collect()
    }
    pub fn enabled(&self, key: &str, offered: bool) -> bool {
        offered
            && if opt_in(key) {
                self.keys(OPT_INS).contains(key)
            } else {
                !self.keys(OPT_OUTS).contains(key)
            }
    }
    fn set(&mut self, key: &str, enabled: bool) {
        let storage = if opt_in(key) { OPT_INS } else { OPT_OUTS };
        let mut keys = self
            .keys(storage)
            .into_iter()
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        let include = if storage == OPT_INS {
            enabled
        } else {
            !enabled
        };
        if include {
            keys.insert(key.into());
        } else {
            keys.remove(key);
        }
        self.values.insert(
            storage.into(),
            serde_json::to_value(keys).expect("string set is serializable"),
        );
    }
    /// The switches `stored` holds; unreadable or absent bytes mean none.
    pub fn from_stored(stored: Option<&StoredValue>) -> Self {
        stored
            .and_then(|stored| serde_json::from_slice(&stored.bytes).ok())
            .unwrap_or_default()
    }

    fn encode(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec_pretty(self).map_err(|error| error.to_string())
    }

    /// Switches with `keys` turned off, for a profile that kept them in an
    /// older settings file.
    pub fn disabled(keys: impl IntoIterator<Item = String>) -> Self {
        let mut switches = Self::default();
        for key in keys {
            switches.set(&key, false);
        }
        switches
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.encode().expect("switches are serializable")
    }
}

/// The process's beta switches. Clones share them.
#[derive(Clone)]
pub struct BetaSwitches(StoredDocument<Switches>);

struct SharedSwitches(BetaSwitches);

impl Global for SharedSwitches {}

impl BetaSwitches {
    /// The switches every window shares; the first window's `stored` value
    /// seeds them.
    pub fn shared(storage: Rc<dyn Storage>, stored: Option<StoredValue>, cx: &mut App) -> Self {
        if let Some(shared) = cx.try_global::<SharedSwitches>() {
            return shared.0.clone();
        }
        let switches = Self(StoredDocument::new(
            storage,
            BETA_FEATURES_KEY,
            Switches::from_stored(stored.as_ref()),
            stored.map(|stored| stored.revision),
            Switches::encode,
            cx.foreground_executor().clone(),
        ));
        cx.set_global(SharedSwitches(switches.clone()));
        switches
    }

    pub fn enabled(&self, key: &str, offered: bool) -> bool {
        self.0.read(|switches| switches.enabled(key, offered))
    }

    pub fn set(&self, key: &str, enabled: bool) {
        self.0.update(|switches| switches.set(key, enabled));
    }

    pub fn clear(&self) {
        self.0.update(|switches| {
            switches
                .values
                .insert(OPT_INS.into(), serde_json::json!([]));
            switches
                .values
                .insert(OPT_OUTS.into(), serde_json::json!([]));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn stored(switches: &Switches) -> StoredValue {
        StoredValue {
            bytes: switches.to_bytes(),
            revision: "r1".into(),
        }
    }

    #[test]
    fn cloud_beta_is_off_in_a_fresh_profile_and_sign_in_persists_opt_in() {
        let mut switches = Switches::default();
        assert!(!switches.enabled("cloud_sessions", true));
        switches.set("cloud_sessions", true);
        let mut loaded = Switches::from_stored(Some(&stored(&switches)));
        assert!(loaded.enabled("cloud_sessions", true));
        assert!(loaded.keys(OPT_INS).contains("cloud_sessions"));
        loaded.set("cloud_sessions", false);
        assert!(!loaded.enabled("cloud_sessions", true));
    }

    #[test]
    fn remote_hosts_beta_is_opt_in_and_stored_where_the_server_reads_it() {
        let mut switches = Switches::default();
        assert!(!switches.enabled("remote_hosts", true));
        switches.set("remote_hosts", true);
        let loaded = Switches::from_stored(Some(&stored(&switches)));
        assert!(loaded.enabled("remote_hosts", true));
        assert!(loaded.keys(OPT_INS).contains("remote_hosts"));
        assert!(!loaded.keys(OPT_OUTS).contains("remote_hosts"));
    }

    #[test]
    fn opt_in_is_off_until_chosen_and_backend_kill_switch_wins() {
        let mut switches = Switches::default();
        assert!(!switches.enabled("edge_toolbar", true));
        switches.set("edge_toolbar", true);
        assert!(switches.enabled("edge_toolbar", true));
        assert!(!switches.enabled("edge_toolbar", false));
        switches.set("edge_toolbar", false);
        assert!(!switches.enabled("edge_toolbar", true));
    }
    #[test]
    fn opt_out_stays_on_until_chosen_and_is_independent_of_opt_in() {
        let mut switches = Switches::default();
        assert!(switches.enabled("session_references_popover", true));
        switches.set("session_references_popover", false);
        switches.set("edge_toolbar", true);
        assert!(!switches.enabled("session_references_popover", true));
        assert!(switches.enabled("edge_toolbar", true));
        switches.set("session_references_popover", true);
        assert!(switches.enabled("session_references_popover", true));
    }
    #[test]
    fn exact_storage_keys_round_trip_and_preserve_future_values() {
        let mut switches: Switches = serde_json::from_value(
            serde_json::json!({"future":42,"chro:beta-features-on":["future_flag",3]}),
        )
        .unwrap();
        switches.set("edge_toolbar", true);
        let loaded = Switches::from_stored(Some(&stored(&switches)));
        assert!(loaded.enabled("edge_toolbar", true));
        assert!(loaded.keys(OPT_INS).contains("future_flag"));
        assert_eq!(loaded.values["future"], 42);
        assert_eq!(Switches::from_stored(None).values.len(), 0);
    }

    #[test]
    fn switches_kept_in_older_settings_start_turned_off() {
        let switches = Switches::disabled(["session_references_popover".to_owned()]);
        assert!(!switches.enabled("session_references_popover", true));
        assert!(switches.enabled("other_flag", true));
    }

    #[gpui::test]
    fn every_window_shares_the_switches_and_changes_are_stored(cx: &mut gpui::TestAppContext) {
        let storage = Rc::new(crate::stored_document::testing::MemoryStorage::default());
        let first = cx.update(|cx| BetaSwitches::shared(storage.clone(), None, cx));
        first.set("edge_toolbar", true);
        let second = cx.update(|cx| BetaSwitches::shared(storage.clone(), None, cx));
        assert!(second.enabled("edge_toolbar", true));
        cx.run_until_parked();
        let stored = Switches::from_stored(storage.get(BETA_FEATURES_KEY).as_ref());
        assert!(stored.enabled("edge_toolbar", true));
        second.clear();
        assert!(!first.enabled("edge_toolbar", true));
    }
}
