//! Feature-flag registry and the user's switches.
//!
//! The registry is the single source of truth for which flags exist, who owns
//! them, their code-defined defaults and when they must be retired. Keeping
//! the ledger in code means a flag and the branch it guards live together,
//! so they cannot drift apart. The desktop's server serves the resolved
//! values; every client falls back to these defaults until it has them.
//!
//! Whether a feature is offered is the registry's (and so the kill switch's);
//! the user's switch decides only within that.

use std::collections::{BTreeMap, BTreeSet};

use strum::IntoEnumIterator;
use strum_macros::EnumIter;

/// Where a flag sits in its lifecycle. Every flag eventually leaves the
/// registry: `Graduated` (the feature won, fold it into the code and delete
/// the flag) or `Killed` (the feature lost, delete the feature and the flag).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Off by default, behind a flag, being measured.
    Experimental,
    /// Being ramped from a small cohort toward everyone.
    RollingOut,
    /// Won. Pending removal of the flag (code becomes unconditional).
    Graduated,
    /// Lost. Pending removal of the feature and the flag.
    Killed,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Experimental => "experimental",
            Status::RollingOut => "rolling_out",
            Status::Graduated => "graduated",
            Status::Killed => "killed",
        }
    }
}

/// Who decides whether a flag is on for a given installation.
///
/// This is the flag's rollout owner, a separate axis from [`Status`] (its
/// lifecycle stage). A flag can be `Experimental` and still be `Local`: it is
/// dark, and the code is what keeps it dark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rollout {
    /// The code decides the default.
    Local,
}

impl Rollout {
    pub fn as_str(self) -> &'static str {
        match self {
            Rollout::Local => "local",
        }
    }
}

/// Storage key of the opt-in features the user turned on.
pub const OPT_INS_KEY: &str = "chro:beta-features-on";
/// Storage key of the opt-out features the user turned off.
pub const OPT_OUTS_KEY: &str = "chro:beta-features-off";

/// What the user's switch in Settings > Beta features does for a flag that is
/// offered. Whether it is offered stays with the registry, so turning a flag
/// off for everyone (the kill switch) always wins over any user's switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserSwitch {
    /// On once offered; the user may turn it off.
    OptOut,
    /// Offered but off until the user turns it on (a beta the user chooses).
    OptIn,
}

impl UserSwitch {
    pub fn as_str(self) -> &'static str {
        match self {
            UserSwitch::OptOut => "opt-out",
            UserSwitch::OptIn => "opt-in",
        }
    }

    /// The list the user's choice is recorded in.
    pub fn storage_key(self) -> &'static str {
        match self {
            UserSwitch::OptOut => OPT_OUTS_KEY,
            UserSwitch::OptIn => OPT_INS_KEY,
        }
    }

    /// Whether the feature is on, given whether it is offered and whether its
    /// key is in this switch's list.
    pub fn is_on(self, offered: bool, listed: bool) -> bool {
        offered
            && match self {
                UserSwitch::OptOut => !listed,
                UserSwitch::OptIn => listed,
            }
    }

    /// Whether turning the feature on (or off) puts its key in the list.
    pub fn lists(self, on: bool) -> bool {
        match self {
            UserSwitch::OptOut => !on,
            UserSwitch::OptIn => on,
        }
    }
}

/// Every feature flag known to the application.
///
/// To add a flag: add a variant here and a matching arm in [`Flag::meta`]. The
/// compiler forces the metadata to exist, and the tests force a valid key and a
/// future retire-by date. To remove a flag: delete the variant (and its guarded
/// branch); `FLAGS.md` and `vectors/flags.json` regenerate from the tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, EnumIter)]
pub enum Flag {
    SessionReferencesPopover,
    EdgeToolbar,
    CloudSessions,
    RemoteHosts,
}

/// Static description of a flag. The `key` is the identifier every client
/// and the server share.
#[derive(Debug, Clone)]
pub struct FlagMeta {
    pub key: &'static str,
    pub owner: &'static str,
    /// Creation date, `YYYY-MM-DD`.
    pub created: &'static str,
    /// Retire-by date, `YYYY-MM-DD`. The lifecycle test fails once this is past.
    pub retire_by: &'static str,
    /// The code-defined default value.
    pub default_enabled: bool,
    pub rollout: Rollout,
    /// What the user's switch does once the flag is offered.
    pub user_switch: UserSwitch,
    pub status: Status,
    pub description: &'static str,
}

impl Flag {
    pub fn key(self) -> &'static str {
        self.meta().key
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Flag::iter().find(|flag| flag.key() == key)
    }

    pub fn meta(self) -> FlagMeta {
        match self {
            Flag::SessionReferencesPopover => FlagMeta {
                key: "session_references_popover",
                owner: "@n-asuy",
                created: "2026-06-14",
                retire_by: "2027-02-19",
                // Shipped: it was served to every user while rollout went
                // through PostHog, so the code-defined default keeps it on.
                // The opt-out switch in Settings > Beta features turns it off.
                default_enabled: true,
                rollout: Rollout::Local,
                user_switch: UserSwitch::OptOut,
                status: Status::Experimental,
                description: "Show the task references popover (Uses / Referenced by) in the session composer.",
            },
            Flag::CloudSessions => FlagMeta {
                key: "cloud_sessions",
                owner: "@n-asuy",
                created: "2026-11-19",
                retire_by: "2027-02-19",
                default_enabled: false,
                rollout: Rollout::Local,
                user_switch: UserSwitch::OptIn,
                status: Status::Experimental,
                description: "Offer Cloud as the execution location for a new session.",
            },
            Flag::RemoteHosts => FlagMeta {
                key: "remote_hosts",
                owner: "@n-asuy",
                created: "2026-12-05",
                retire_by: "2027-03-05",
                // Off until the desktop offers the remote host surfaces
                // (location picker, Settings › 接続); the server already
                // refuses host sessions unless the profile opted in.
                default_enabled: false,
                rollout: Rollout::Local,
                user_switch: UserSwitch::OptIn,
                status: Status::Experimental,
                description: "Offer remote hosts (a machine running the Hermes agent's API) as an execution location and delegation target.",
            },
            Flag::EdgeToolbar => FlagMeta {
                key: "edge_toolbar",
                owner: "@n-asuy",
                created: "2026-11-17",
                retire_by: "2027-02-17",
                // Offered to everyone as a beta the user chooses: the window
                // floats over every other app, so it must never appear
                // uninvited. It stays off until the user turns it on in
                // Settings > Beta features (opt-in); setting this to false
                // withdraws it from everyone.
                default_enabled: true,
                rollout: Rollout::Local,
                user_switch: UserSwitch::OptIn,
                status: Status::Experimental,
                description: "Show the screen-edge toolbar window: session dots, an Unread pager and a compact session panel for quick replies.",
            },
        }
    }
}

/// Metadata for every flag, sorted by key. Drives `FLAGS.md`, the shared
/// vectors and the in-app developer panel.
pub fn registry() -> Vec<FlagMeta> {
    let mut metas: Vec<FlagMeta> = Flag::iter().map(Flag::meta).collect();
    metas.sort_by(|a, b| a.key.cmp(b.key));
    metas
}

/// Every flag's value for this installation. Flags are resolved locally from
/// the code defaults; Cloud availability is authorized separately by Access.
pub fn resolve_all() -> BTreeMap<String, bool> {
    registry()
        .into_iter()
        .map(|meta| (meta.key.to_string(), meta.default_enabled))
        .collect()
}

/// What a key's switch does. A key the registry does not know (a retired
/// flag still in someone's settings) behaves as opt-out.
pub fn user_switch(key: &str) -> UserSwitch {
    Flag::from_key(key).map_or(UserSwitch::OptOut, |flag| flag.meta().user_switch)
}

/// The user's choices on one machine: opt-in features turned on and opt-out
/// features turned off.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserSwitches {
    pub opted_in: BTreeSet<String>,
    pub opted_out: BTreeSet<String>,
}

impl UserSwitches {
    fn list(&self, switch: UserSwitch) -> &BTreeSet<String> {
        match switch {
            UserSwitch::OptIn => &self.opted_in,
            UserSwitch::OptOut => &self.opted_out,
        }
    }

    /// Whether `key` is on, given whether the registry offers it.
    pub fn is_on(&self, key: &str, offered: bool) -> bool {
        let switch = user_switch(key);
        switch.is_on(offered, self.list(switch).contains(key))
    }

    pub fn set(&mut self, key: &str, on: bool) {
        let switch = user_switch(key);
        let list = match switch {
            UserSwitch::OptIn => &mut self.opted_in,
            UserSwitch::OptOut => &mut self.opted_out,
        };
        if switch.lists(on) {
            list.insert(key.to_owned());
        } else {
            list.remove(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn keys_are_unique_and_well_formed() {
        let mut seen = HashSet::new();
        for meta in registry() {
            assert!(seen.insert(meta.key), "duplicate flag key: {}", meta.key);
            assert!(
                !meta.key.is_empty()
                    && meta
                        .key
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
                "flag key must be snake_case ascii: {}",
                meta.key
            );
            assert!(!meta.owner.is_empty(), "flag {} has no owner", meta.key);
            assert!(
                !meta.description.is_empty(),
                "flag {} has no description",
                meta.key
            );
        }
    }

    #[test]
    fn dates_parse() {
        for meta in registry() {
            chrono::NaiveDate::parse_from_str(meta.created, "%Y-%m-%d")
                .unwrap_or_else(|_| panic!("flag {} has invalid created date", meta.key));
            chrono::NaiveDate::parse_from_str(meta.retire_by, "%Y-%m-%d")
                .unwrap_or_else(|_| panic!("flag {} has invalid retire_by date", meta.key));
        }
    }

    /// Lifecycle enforcement: a flag past its retire-by date fails CI. When this
    /// fires, decide the flag's fate (graduate the code or delete the feature),
    /// remove the variant, and regenerate `FLAGS.md`. Do not just bump the date
    /// without a reason.
    #[test]
    fn retire_by_dates_are_in_the_future() {
        let today = chrono::Utc::now().date_naive();
        let overdue: Vec<String> = registry()
            .into_iter()
            .filter_map(|meta| {
                let retire = chrono::NaiveDate::parse_from_str(meta.retire_by, "%Y-%m-%d").ok()?;
                (retire < today).then(|| format!("{} (retire_by {})", meta.key, meta.retire_by))
            })
            .collect();

        assert!(
            overdue.is_empty(),
            "flags past their retire-by date must be graduated or deleted: {}",
            overdue.join(", ")
        );
    }

    #[test]
    fn resolving_returns_every_default() {
        let resolved = resolve_all();
        for meta in registry() {
            assert_eq!(resolved.get(meta.key), Some(&meta.default_enabled));
        }
    }

    #[test]
    fn opt_in_is_off_until_chosen_and_the_kill_switch_wins() {
        let mut switches = UserSwitches::default();
        assert!(!switches.is_on("edge_toolbar", true));
        switches.set("edge_toolbar", true);
        assert!(switches.is_on("edge_toolbar", true));
        assert!(switches.opted_in.contains("edge_toolbar"));
        assert!(!switches.is_on("edge_toolbar", false));
        switches.set("edge_toolbar", false);
        assert!(!switches.is_on("edge_toolbar", true));
    }

    #[test]
    fn opt_out_stays_on_until_chosen_and_unknown_keys_are_opt_out() {
        let mut switches = UserSwitches::default();
        assert!(switches.is_on("session_references_popover", true));
        switches.set("session_references_popover", false);
        assert!(switches.opted_out.contains("session_references_popover"));
        assert!(!switches.is_on("session_references_popover", true));
        assert_eq!(user_switch("retired_flag"), UserSwitch::OptOut);
        assert!(switches.is_on("retired_flag", true));
    }

    /// Regenerates `FLAGS.md` from the registry. This is the human-readable
    /// ledger and is always derived, never hand-edited.
    #[test]
    fn flags_doc_matches_registry() {
        let mut out = String::new();
        out.push_str("# Feature flags\n\n");
        out.push_str("<!-- Generated by `cargo test -p domain-rules`. Do not edit by hand. -->\n");
        out.push_str("<!-- Source of truth: crates/domain-rules/src/flags.rs -->\n\n");
        out.push_str(
            "| Key | Status | Rollout | User switch | Owner | Created | Retire by | Default | Description |\n",
        );
        out.push_str("| --- | --- | --- | --- | --- | --- | --- | --- | --- |\n");
        for meta in registry() {
            out.push_str(&format!(
                "| `{}` | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                meta.key,
                meta.status.as_str(),
                meta.rollout.as_str(),
                meta.user_switch.as_str(),
                meta.owner,
                meta.created,
                meta.retire_by,
                if meta.default_enabled { "on" } else { "off" },
                meta.description,
            ));
        }

        out.push_str("\n## Trying a flag on your own machine\n\n");
        out.push_str(
            "Use Settings > Beta features to choose offered features on this machine. \
             Cloud sessions additionally require a successful Access sign-in.\n",
        );

        assert_eq!(include_str!("../FLAGS.md"), out);
    }
}
