//! The desktop's feature flags and this phone's switches
//! (lib/feature-flags-store.ts). The desktop decides whether a feature is
//! offered; the phone's switch decides within that, so withdrawing a feature
//! wins. The switches stay on the phone, as the desktop's stay on its machine.
use super::model::Observed;
use super::Client;
use crate::store::Defaults;
use mobile_link::client::RawRequest;
use serde::Deserialize;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

/// The desktop's flags the phone gates something with (lib/flags.generated.ts;
/// the edge toolbar's is the desktop's own).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FeatureFlag {
    CloudSessions,
    SessionReferencesPopover,
}

impl FeatureFlag {
    pub const ALL: [Self; 2] = [Self::CloudSessions, Self::SessionReferencesPopover];

    pub fn key(self) -> &'static str {
        match self {
            Self::CloudSessions => "cloud_sessions",
            Self::SessionReferencesPopover => "session_references_popover",
        }
    }

    /// The value until the desktop's registry says otherwise.
    pub fn is_on_by_default(self) -> bool {
        false
    }

    /// Off until switched on; the others are on until switched off.
    pub fn is_opt_in(self) -> bool {
        self == Self::CloudSessions
    }
}

/// The registry overlaid on the defaults, and this phone's switches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeatureFlagState {
    resolved: HashMap<String, bool>,
    /// Opt-out features switched off on this phone.
    opted_out: BTreeSet<String>,
    /// Opt-in features switched on on this phone.
    opted_in: BTreeSet<String>,
}

impl FeatureFlagState {
    pub fn new(opted_out: BTreeSet<String>, opted_in: BTreeSet<String>) -> Self {
        let mut state = Self {
            resolved: HashMap::new(),
            opted_out,
            opted_in,
        };
        state.adopt(&HashMap::new());
        state
    }

    /// The desktop's values over the defaults; a flag it does not name is at its default.
    pub fn adopt(&mut self, registry: &HashMap<String, bool>) {
        self.resolved = FeatureFlag::ALL
            .iter()
            .map(|flag| (flag.key().to_owned(), flag.is_on_by_default()))
            .collect();
        self.resolved
            .extend(registry.iter().map(|(k, v)| (k.clone(), *v)));
    }

    pub fn is_offered(&self, flag: FeatureFlag) -> bool {
        self.resolved.get(flag.key()).copied().unwrap_or(false)
    }

    pub fn is_enabled(&self, flag: FeatureFlag) -> bool {
        // Cloud is offered locally; the desktop's Access separately authorizes its use.
        if flag != FeatureFlag::CloudSessions && !self.is_offered(flag) {
            return false;
        }
        if flag.is_opt_in() {
            self.opted_in.contains(flag.key())
        } else {
            !self.opted_out.contains(flag.key())
        }
    }

    pub fn set_enabled(&mut self, flag: FeatureFlag, on: bool) {
        let key = flag.key().to_owned();
        let set = if flag.is_opt_in() {
            &mut self.opted_in
        } else {
            &mut self.opted_out
        };
        if on == flag.is_opt_in() {
            set.insert(key);
        } else {
            set.remove(&key);
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Flags {
    state: FeatureFlagState,
    /// The active desktop's registry has been read.
    loaded: bool,
}

/// The flags of the active desktop, shared by the screens that gate on them.
#[derive(Clone)]
pub struct FeatureFlags {
    flags: Observed<Flags>,
    defaults: Arc<dyn Defaults>,
}

impl FeatureFlags {
    /// The UserDefaults keys of the phone's switches.
    pub const OPT_OUTS_KEY: &'static str = "chro:beta-features-off";
    pub const OPT_INS_KEY: &'static str = "chro:beta-features-on";

    pub fn new(defaults: Arc<dyn Defaults>) -> Self {
        let read = |key| {
            defaults
                .string(key)
                .and_then(|json| serde_json::from_str::<BTreeSet<String>>(&json).ok())
                .unwrap_or_default()
        };
        let state = FeatureFlagState::new(read(Self::OPT_OUTS_KEY), read(Self::OPT_INS_KEY));
        Self {
            flags: Observed::new(Flags {
                state,
                loaded: false,
            }),
            defaults,
        }
    }

    /// Reads the desktop's registry; a desktop that does not answer leaves the flags as they are.
    pub async fn load(&self, client: &Client) {
        #[derive(Deserialize)]
        struct Flag {
            key: String,
            enabled: bool,
        }
        #[derive(Deserialize)]
        struct Registry {
            flags: Vec<Flag>,
        }
        let Ok(registry) = client
            .json::<Registry>(RawRequest::get("/rpc/flags/registry"))
            .await
        else {
            return;
        };
        let registry: HashMap<String, bool> = registry
            .flags
            .into_iter()
            .map(|f| (f.key, f.enabled))
            .collect();
        self.flags.update(|flags| {
            flags.state.adopt(&registry);
            flags.loaded = true;
        });
    }

    /// Another desktop: back to the defaults until its registry is read.
    pub fn reset(&self) {
        self.flags.update(|flags| {
            flags.state.adopt(&HashMap::new());
            flags.loaded = false;
        });
    }

    pub fn is_loaded(&self) -> bool {
        self.flags.read(|f| f.loaded)
    }

    pub fn is_offered(&self, flag: FeatureFlag) -> bool {
        self.flags.read(|f| f.state.is_offered(flag))
    }

    pub fn is_enabled(&self, flag: FeatureFlag) -> bool {
        self.flags.read(|f| f.state.is_enabled(flag))
    }

    pub fn set_enabled(&self, flag: FeatureFlag, on: bool) {
        let (out, ins) = self.flags.update(|flags| {
            flags.state.set_enabled(flag, on);
            (flags.state.opted_out.clone(), flags.state.opted_in.clone())
        });
        let encode = |set: &BTreeSet<String>| serde_json::to_string(set).expect("strings encode");
        self.defaults
            .set_string(Self::OPT_OUTS_KEY, Some(&encode(&out)));
        self.defaults
            .set_string(Self::OPT_INS_KEY, Some(&encode(&ins)));
    }

    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.flags.changes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemoryDefaults;
    use mobile_link::client::testing::{default_answer, ok, FakeDesk};
    use serde_json::json;

    async fn client(desk: &FakeDesk) -> Client {
        let link = desk.link(&desk.offer().device_token);
        link.start();
        Client::new(link, tokio::runtime::Handle::current())
    }

    #[test]
    fn the_desktop_offers_and_the_phone_switches_within_it() {
        let mut state = FeatureFlagState::default();
        state.adopt(&HashMap::new());
        let references = FeatureFlag::SessionReferencesPopover;
        assert!(!state.is_offered(references));
        assert!(!state.is_enabled(references));
        state.adopt(&HashMap::from([(references.key().to_owned(), true)]));
        assert!(state.is_enabled(references), "opt-out features start on");
        state.set_enabled(references, false);
        assert!(!state.is_enabled(references));
        // Cloud is opt-in and not gated on the registry.
        assert!(!state.is_enabled(FeatureFlag::CloudSessions));
        state.set_enabled(FeatureFlag::CloudSessions, true);
        assert!(state.is_enabled(FeatureFlag::CloudSessions));
        // Withdrawn by the desktop: off whatever the switch says.
        state.set_enabled(references, true);
        state.adopt(&HashMap::from([(references.key().to_owned(), false)]));
        assert!(!state.is_enabled(references));
    }

    #[tokio::test(start_paused = true)]
    async fn the_registry_loads_and_the_switches_persist_on_the_phone() {
        let desk = FakeDesk::new();
        desk.answer(|r| match r.params["path"].as_str() {
            Some("/rpc/flags/registry") => vec![ok(
                &r.id,
                json!({"status": 200, "body": {"flags": [
                    {"key": "session_references_popover", "enabled": true},
                    {"key": "edge_toolbar", "enabled": true}
                ]}}),
            )],
            _ => default_answer(r),
        });
        let client = client(&desk).await;
        let defaults = Arc::new(MemoryDefaults::default());
        let flags = FeatureFlags::new(defaults.clone());
        assert!(!flags.is_loaded());
        flags.load(&client).await;
        assert!(flags.is_loaded());
        assert!(flags.is_enabled(FeatureFlag::SessionReferencesPopover));
        flags.set_enabled(FeatureFlag::SessionReferencesPopover, false);
        flags.set_enabled(FeatureFlag::CloudSessions, true);

        let relaunched = FeatureFlags::new(defaults.clone());
        relaunched.load(&client).await;
        assert!(!relaunched.is_enabled(FeatureFlag::SessionReferencesPopover));
        assert!(relaunched.is_enabled(FeatureFlag::CloudSessions));
        relaunched.reset();
        assert!(!relaunched.is_offered(FeatureFlag::SessionReferencesPopover));
        assert!(!relaunched.is_loaded());
        client.link().stop();
    }
}
