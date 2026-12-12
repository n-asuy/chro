//! What the window knows about the coding agents: the executor catalog (the
//! default profile, the configured executors and their models), the state
//! of a default-profile save, which agent CLIs are installed, and the agent
//! install status. The store is an entity: it applies what a feed changed
//! and publishes it as an [`AgentChanges`], which the views that show agents
//! subscribe to.

use backend_protocol::{BaseCodingAgent, ExecutorProfileId};
use gpui::Context;

use crate::runtime_options::{self, ModelOption};
use crate::services::{
    AgentFeedDelta, CliStatusState, ExecutorCatalogState, ExecutorInstallStatusState,
    ExecutorProfileUpdateState,
};

pub(in crate::shell) struct AgentStore {
    catalog: ExecutorCatalogState,
    profile_update: ExecutorProfileUpdateState,
    cli_status: CliStatusState,
    install_status: ExecutorInstallStatusState,
}

impl Default for AgentStore {
    fn default() -> Self {
        Self {
            catalog: ExecutorCatalogState::Loading,
            profile_update: ExecutorProfileUpdateState::Idle,
            cli_status: CliStatusState::NotLoaded,
            install_status: ExecutorInstallStatusState::NotLoaded,
        }
    }
}

/// Which agent states a change moved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::shell) struct AgentChanges {
    pub(in crate::shell) catalog: bool,
    pub(in crate::shell) profile_update: bool,
    pub(in crate::shell) cli_status: bool,
    pub(in crate::shell) install_status: bool,
}

impl AgentChanges {
    pub(in crate::shell) fn any(&self) -> bool {
        *self != Self::default()
    }

    /// The executors, profiles or models a session can run with changed, or
    /// the state of saving the default profile.
    pub(in crate::shell) fn profiles(&self) -> bool {
        self.catalog || self.profile_update
    }

    /// What the top bar's agent status shows changed.
    pub(in crate::shell) fn availability(&self) -> bool {
        self.cli_status || self.install_status
    }
}

impl gpui::EventEmitter<AgentChanges> for AgentStore {}

impl AgentStore {
    pub(in crate::shell) fn catalog(&self) -> &ExecutorCatalogState {
        &self.catalog
    }

    pub(in crate::shell) fn profile_update(&self) -> &ExecutorProfileUpdateState {
        &self.profile_update
    }

    pub(in crate::shell) fn cli_status(&self) -> &CliStatusState {
        &self.cli_status
    }

    pub(in crate::shell) fn install_status(&self) -> &ExecutorInstallStatusState {
        &self.install_status
    }

    /// The profile new sessions run with, once the catalog loaded.
    pub(in crate::shell) fn global_executor_profile(&self) -> Option<&ExecutorProfileId> {
        match &self.catalog {
            ExecutorCatalogState::Ready { envelope, .. } => Some(&envelope.profile),
            ExecutorCatalogState::Loading | ExecutorCatalogState::Failed(_) => None,
        }
    }

    /// The models of the configured executors.
    pub(in crate::shell) fn runtime_models(&self) -> Vec<ModelOption> {
        match &self.catalog {
            ExecutorCatalogState::Ready {
                envelope,
                pi_models,
                agent_models,
            } => {
                let available = &envelope.profiles.executors;
                runtime_options::with_catalog(pi_models, agent_models)
                    .into_iter()
                    .filter(|model| available.contains_key(&model.executor))
                    .collect()
            }
            ExecutorCatalogState::Loading | ExecutorCatalogState::Failed(_) => Vec::new(),
        }
    }

    /// The configured executors, in the order agents are listed.
    pub(in crate::shell) fn available_executors(&self) -> Vec<BaseCodingAgent> {
        let ExecutorCatalogState::Ready { envelope, .. } = &self.catalog else {
            return Vec::new();
        };
        BaseCodingAgent::ALL
            .into_iter()
            .filter(|executor| envelope.profiles.executors.contains_key(executor))
            .collect()
    }

    /// Whether the default profile can be edited now: it loaded and no save
    /// of it is in flight.
    pub(in crate::shell) fn default_profile_editable(&self) -> bool {
        self.global_executor_profile().is_some()
            && !matches!(self.profile_update, ExecutorProfileUpdateState::Saving)
    }

    /// Agents the default can be set to: those the server can run, narrowed
    /// to the installed ones (plus the current default) once the CLI scan has
    /// reported.
    pub(in crate::shell) fn default_agent_candidates(
        &self,
        current: BaseCodingAgent,
    ) -> Vec<BaseCodingAgent> {
        let installed = self
            .cli_status
            .status()
            .map(|status| {
                status
                    .agents
                    .iter()
                    .filter(|agent| agent.found)
                    .filter_map(|agent| BaseCodingAgent::from_cli_name(&agent.name))
                    .collect::<Vec<_>>()
            })
            .filter(|found| !found.is_empty());
        self.available_executors()
            .into_iter()
            .filter(|agent| {
                *agent == current || installed.as_ref().is_none_or(|found| found.contains(agent))
            })
            .collect()
    }

    /// Takes the agent states a feed carried, publishes which moved, and
    /// returns that.
    pub(in crate::shell) fn apply_feed(
        &mut self,
        delta: AgentFeedDelta,
        cx: &mut Context<Self>,
    ) -> AgentChanges {
        fn replace<T: PartialEq>(held: &mut T, next: Option<T>) -> bool {
            match next {
                Some(next) if next != *held => {
                    *held = next;
                    true
                }
                _ => false,
            }
        }
        let changes = AgentChanges {
            catalog: replace(&mut self.catalog, delta.executor_catalog),
            profile_update: replace(&mut self.profile_update, delta.executor_profile_update),
            cli_status: replace(&mut self.cli_status, delta.cli_status),
            install_status: replace(&mut self.install_status, delta.executor_install_status),
        };
        if changes.any() {
            cx.emit(changes.clone());
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::AppContext as _;

    use super::*;

    fn catalog(executors: &[BaseCodingAgent]) -> ExecutorCatalogState {
        let name = |executor: &BaseCodingAgent| {
            serde_json::to_value(executor)
                .ok()
                .and_then(|name| name.as_str().map(str::to_owned))
                .expect("an executor name")
        };
        let profiles = executors
            .iter()
            .map(|executor| {
                let name = name(executor);
                let configuration = serde_json::json!({ "DEFAULT": { name.clone(): {} } });
                (name, configuration)
            })
            .collect::<serde_json::Map<_, _>>();
        ExecutorCatalogState::Ready {
            envelope: serde_json::from_value(serde_json::json!({
                "profile": {"executor": name(&executors[0]), "variant": "DEFAULT"},
                "profiles": {"executors": profiles},
            }))
            .expect("an executor profile envelope"),
            pi_models: Vec::new(),
            agent_models: Vec::new(),
        }
    }

    #[gpui::test]
    fn the_store_publishes_exactly_the_states_that_moved(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| AgentStore::default());
        let published = Rc::new(RefCell::new(Vec::new()));
        let seen = published.clone();
        cx.update(|cx| {
            cx.subscribe(&store, move |_, changes: &AgentChanges, _| {
                seen.borrow_mut().push(changes.clone());
            })
            .detach();
        });
        store.read_with(cx, |store, _| {
            assert_eq!(store.global_executor_profile(), None);
            assert!(store.available_executors().is_empty());
            assert!(store.runtime_models().is_empty());
        });

        let ready = catalog(&[BaseCodingAgent::Codex, BaseCodingAgent::ClaudeCode]);
        let changes = store.update(cx, |store, cx| {
            store.apply_feed(
                AgentFeedDelta {
                    executor_catalog: Some(ready.clone()),
                    cli_status: Some(CliStatusState::Loading(None)),
                    ..AgentFeedDelta::default()
                },
                cx,
            )
        });
        assert_eq!(
            changes,
            AgentChanges {
                catalog: true,
                cli_status: true,
                ..AgentChanges::default()
            }
        );
        assert!(changes.profiles() && changes.availability());
        store.read_with(cx, |store, _| {
            assert_eq!(
                store
                    .global_executor_profile()
                    .map(|profile| profile.executor),
                Some(BaseCodingAgent::Codex)
            );
            assert_eq!(
                store.available_executors(),
                BaseCodingAgent::ALL
                    .into_iter()
                    .filter(|executor| matches!(
                        executor,
                        BaseCodingAgent::Codex | BaseCodingAgent::ClaudeCode
                    ))
                    .collect::<Vec<_>>(),
                "listed in the agents' own order"
            );
        });

        // The same catalog again moves nothing; a save does.
        let changes = store.update(cx, |store, cx| {
            store.apply_feed(
                AgentFeedDelta {
                    executor_catalog: Some(ready),
                    executor_profile_update: Some(ExecutorProfileUpdateState::Saving),
                    ..AgentFeedDelta::default()
                },
                cx,
            )
        });
        assert_eq!(
            changes,
            AgentChanges {
                profile_update: true,
                ..AgentChanges::default()
            }
        );
        assert!(changes.profiles() && !changes.availability());
        let changes = store.update(cx, |store, cx| {
            store.apply_feed(AgentFeedDelta::default(), cx)
        });
        assert!(!changes.any());
        assert_eq!(published.borrow().len(), 2);
        store.read_with(cx, |store, _| {
            assert_eq!(store.profile_update(), &ExecutorProfileUpdateState::Saving);
            assert_eq!(store.cli_status(), &CliStatusState::Loading(None));
            assert_eq!(
                store.install_status(),
                &ExecutorInstallStatusState::NotLoaded
            );
        });
    }

    #[gpui::test]
    fn the_default_profile_is_editable_once_loaded_and_between_saves(
        cx: &mut gpui::TestAppContext,
    ) {
        let store = cx.new(|_| AgentStore::default());
        store.read_with(cx, |store, _| assert!(!store.default_profile_editable()));
        let apply = |delta: AgentFeedDelta, cx: &mut gpui::TestAppContext| {
            store.update(cx, |store, cx| store.apply_feed(delta, cx));
        };
        apply(
            AgentFeedDelta {
                executor_catalog: Some(catalog(&[BaseCodingAgent::Codex])),
                ..AgentFeedDelta::default()
            },
            cx,
        );
        store.read_with(cx, |store, _| assert!(store.default_profile_editable()));
        apply(
            AgentFeedDelta {
                executor_profile_update: Some(ExecutorProfileUpdateState::Saving),
                ..AgentFeedDelta::default()
            },
            cx,
        );
        store.read_with(cx, |store, _| assert!(!store.default_profile_editable()));
    }

    #[gpui::test]
    fn default_candidates_narrow_to_installed_agents_once_scanned(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| AgentStore::default());
        let runnable = [
            BaseCodingAgent::Codex,
            BaseCodingAgent::ClaudeCode,
            BaseCodingAgent::Gemini,
        ];
        store.update(cx, |store, cx| {
            store.apply_feed(
                AgentFeedDelta {
                    executor_catalog: Some(catalog(&runnable)),
                    ..AgentFeedDelta::default()
                },
                cx,
            )
        });
        let candidates = |cx: &mut gpui::TestAppContext| {
            store.read_with(cx, |store, _| {
                store.default_agent_candidates(BaseCodingAgent::Gemini)
            })
        };
        assert_eq!(
            candidates(cx).len(),
            3,
            "every runnable agent before the scan"
        );
        let agent = |executor: BaseCodingAgent, found: bool| serde_json::json!({"name": executor.cli_name(), "found": found, "install_hint": ""});
        let scan: backend_protocol::CliStatusResponse = serde_json::from_value(serde_json::json!({
            "agents": [
                agent(BaseCodingAgent::Codex, true),
                agent(BaseCodingAgent::ClaudeCode, false),
            ],
            "server_version": "0.0.0",
            "latest_release": null,
            "update_available": false,
        }))
        .expect("a CLI status response");
        store.update(cx, |store, cx| {
            store.apply_feed(
                AgentFeedDelta {
                    cli_status: Some(CliStatusState::Ready(scan)),
                    ..AgentFeedDelta::default()
                },
                cx,
            )
        });
        let candidates = candidates(cx);
        assert!(candidates.contains(&BaseCodingAgent::Codex));
        assert!(
            candidates.contains(&BaseCodingAgent::Gemini),
            "the current default stays"
        );
        assert!(!candidates.contains(&BaseCodingAgent::ClaudeCode));
    }
}
