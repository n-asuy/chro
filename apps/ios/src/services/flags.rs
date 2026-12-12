//! The desktop's feature flags and this phone's switches
//! (lib/feature-flags-store.ts). The desktop decides whether a feature is
//! offered; the phone's switch decides within that, so withdrawing a feature
//! wins. The switches stay on the phone, as the desktop's stay on its machine.
use super::model::Observed;
use super::Client;
use crate::store::Defaults;
use domain_rules::flags::{self, Flag, UserSwitches};
use mobile_link::client::RawRequest;
use mobile_link::routes;
use serde::Deserialize;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

/// The registry overlaid on its defaults, and this phone's switches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeatureFlagState {
    resolved: HashMap<String, bool>,
    switches: UserSwitches,
}

impl FeatureFlagState {
    pub fn new(switches: UserSwitches) -> Self {
        let mut state = Self {
            resolved: HashMap::new(),
            switches,
        };
        state.adopt(&HashMap::new());
        state
    }

    /// The desktop's values over the registry's defaults; a flag it does not
    /// name (an older desktop) is at its default.
    pub fn adopt(&mut self, registry: &HashMap<String, bool>) {
        self.resolved = flags::resolve_all().into_iter().collect();
        self.resolved
            .extend(registry.iter().map(|(k, v)| (k.clone(), *v)));
    }

    pub fn is_offered(&self, flag: Flag) -> bool {
        self.resolved.get(flag.key()).copied().unwrap_or(false)
    }

    pub fn is_enabled(&self, flag: Flag) -> bool {
        // Cloud is offered locally; the desktop's Access separately authorizes its use.
        let offered = flag == Flag::CloudSessions || self.is_offered(flag);
        self.switches.is_on(flag.key(), offered)
    }

    pub fn set_enabled(&mut self, flag: Flag, on: bool) {
        self.switches.set(flag.key(), on);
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
    /// The phone's switches live in UserDefaults under the registry's keys.
    pub fn new(defaults: Arc<dyn Defaults>) -> Self {
        let read = |key| {
            defaults
                .string(key)
                .and_then(|json| serde_json::from_str::<BTreeSet<String>>(&json).ok())
                .unwrap_or_default()
        };
        let state = FeatureFlagState::new(UserSwitches {
            opted_in: read(flags::OPT_INS_KEY),
            opted_out: read(flags::OPT_OUTS_KEY),
        });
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
            .json::<Registry>(RawRequest::route(&routes::FLAGS_REGISTRY, &[]))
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

    pub fn is_offered(&self, flag: Flag) -> bool {
        self.flags.read(|f| f.state.is_offered(flag))
    }

    pub fn is_enabled(&self, flag: Flag) -> bool {
        self.flags.read(|f| f.state.is_enabled(flag))
    }

    pub fn set_enabled(&self, flag: Flag, on: bool) {
        let switches = self.flags.update(|flags| {
            flags.state.set_enabled(flag, on);
            flags.state.switches.clone()
        });
        let encode = |set: &BTreeSet<String>| serde_json::to_string(set).expect("strings encode");
        self.defaults
            .set_string(flags::OPT_OUTS_KEY, Some(&encode(&switches.opted_out)));
        self.defaults
            .set_string(flags::OPT_INS_KEY, Some(&encode(&switches.opted_in)));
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
    fn defaults_follow_the_desktops_registry() {
        // The registry ships the references popover on; before the desktop
        // answers, the phone must not hide it.
        let state = FeatureFlagState::new(UserSwitches::default());
        assert!(state.is_offered(Flag::SessionReferencesPopover));
        assert!(state.is_enabled(Flag::SessionReferencesPopover));
        assert!(!state.is_offered(Flag::CloudSessions));
    }

    #[test]
    fn the_desktop_offers_and_the_phone_switches_within_it() {
        let mut state = FeatureFlagState::new(UserSwitches::default());
        let references = Flag::SessionReferencesPopover;
        state.adopt(&HashMap::from([(references.key().to_owned(), false)]));
        assert!(!state.is_offered(references));
        assert!(!state.is_enabled(references));
        state.adopt(&HashMap::from([(references.key().to_owned(), true)]));
        assert!(state.is_enabled(references), "opt-out features start on");
        state.set_enabled(references, false);
        assert!(!state.is_enabled(references));
        // Cloud is opt-in and not gated on the registry.
        assert!(!state.is_enabled(Flag::CloudSessions));
        state.set_enabled(Flag::CloudSessions, true);
        assert!(state.is_enabled(Flag::CloudSessions));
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
                    {"key": "remote_hosts", "enabled": true}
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
        assert!(flags.is_offered(Flag::RemoteHosts));
        assert!(flags.is_enabled(Flag::SessionReferencesPopover));
        flags.set_enabled(Flag::SessionReferencesPopover, false);
        flags.set_enabled(Flag::CloudSessions, true);

        let relaunched = FeatureFlags::new(defaults.clone());
        relaunched.load(&client).await;
        assert!(!relaunched.is_enabled(Flag::SessionReferencesPopover));
        assert!(relaunched.is_enabled(Flag::CloudSessions));
        relaunched.reset();
        assert!(
            !relaunched.is_offered(Flag::RemoteHosts),
            "back to the defaults"
        );
        assert!(!relaunched.is_loaded());
        client.link().stop();
    }
}
