//! Window-independent dictation preferences. Saved credentials never cross this boundary.
use ui_core::host::HostFuture;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Endpoint {
    #[default]
    OnDevice,
    Remote {
        url: String,
        model: Option<String>,
        has_api_key: bool,
    },
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Preferences {
    pub endpoint: Endpoint,
    pub env_override_url: Option<String>,
    pub remote_active: bool,
}

impl Preferences {
    pub fn saved_key(&self, candidate: &str) -> bool {
        matches!(&self.endpoint, Endpoint::Remote {url, has_api_key:true, ..}
            if url.trim().trim_end_matches('/') == candidate.trim().trim_end_matches('/'))
    }
}

pub enum KeyUpdate {
    Keep,
    Replace(String),
    Clear,
}

pub struct RemoteCheckResult {
    pub latency_ms: u32,
    pub detail: Option<String>,
}

pub trait DictationControlHost {
    fn preferences(&self) -> Preferences;
    fn probe(
        &self,
        url: String,
        model: Option<String>,
        api_key: Option<String>,
        use_saved_key: bool,
    ) -> HostFuture<RemoteCheckResult>;
    fn save_on_device(&self) -> HostFuture<()>;
    fn save_remote(
        &self,
        url: String,
        model: Option<String>,
        api_key_update: KeyUpdate,
    ) -> HostFuture<()>;
}

#[derive(Default)]
pub(crate) enum Status {
    #[default]
    Idle,
    Checking,
    Checked(RemoteCheckResult),
    Saving,
    Failed(String),
}

#[derive(Default)]
pub(crate) struct Draft {
    pub saved: Preferences,
    pub remote: bool,
    pub clear: bool,
    pub status: Status,
    pub generation: u64,
}

impl Draft {
    pub fn load(&mut self, prefs: Preferences) {
        self.changed();
        self.remote =
            prefs.env_override_url.is_some() || matches!(prefs.endpoint, Endpoint::Remote { .. });
        self.saved = prefs;
        self.clear = false;
    }

    pub fn changed(&mut self) {
        self.generation += 1;
        self.status = Status::Idle;
    }

    pub fn key_update(&self, key: &str) -> KeyUpdate {
        if !key.trim().is_empty() {
            KeyUpdate::Replace(key.trim().into())
        } else if self.clear {
            KeyUpdate::Clear
        } else {
            KeyUpdate::Keep
        }
    }

    pub fn checked(&mut self, generation: u64, result: Result<RemoteCheckResult, String>) {
        if self.generation == generation {
            self.status = match result {
                Ok(check) => Status::Checked(check),
                Err(error) => Status::Failed(error),
            };
        }
    }
}

pub(crate) struct Form {
    pub draft: Draft,
    pub url: gpui::Entity<fluid_ui::TextInput>,
    pub key: gpui::Entity<fluid_ui::TextInput>,
    pub model: gpui::Entity<fluid_ui::TextInput>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_selection_and_key_are_bound_to_the_endpoint() {
        let mut draft = Draft::default();
        draft.load(Preferences {
            endpoint: Endpoint::Remote {
                url: "ssh://box:8791".into(),
                model: None,
                has_api_key: true,
            },
            ..Default::default()
        });
        assert!(draft.remote);
        assert!(draft.saved.saved_key("ssh://box:8791/"));
        assert!(!draft.saved.saved_key("ssh://other:8791"));
        assert!(matches!(draft.key_update(""), KeyUpdate::Keep));
        draft.clear = true;
        assert!(matches!(draft.key_update(""), KeyUpdate::Clear));
        draft.load(Preferences::default());
        assert!(!draft.remote && !draft.clear);
    }

    #[test]
    fn editing_invalidates_an_outstanding_check() {
        let mut draft = Draft {
            status: Status::Checking,
            ..Default::default()
        };
        draft.changed();
        draft.checked(0, Err("stale".into()));
        assert!(matches!(draft.status, Status::Idle));
        draft.checked(
            1,
            Ok(RemoteCheckResult {
                latency_ms: 42,
                detail: None,
            }),
        );
        assert!(matches!(
            draft.status,
            Status::Checked(RemoteCheckResult { latency_ms: 42, .. })
        ));
        draft.changed();
        draft.checked(2, Err("offline".into()));
        assert!(matches!(draft.status, Status::Failed(_)));
    }
}
