//! The desktop's first-run setup, driven from the phone: what the desktop
//! found on its PATH, the default agent, and the completion flag it shares.
use super::composer::AgentKind;
use super::sessions::SessionsService;
use super::ui_state::{keys, UiStateService};
use super::Client;
use crate::api::ApiError;
use mobile_link::client::RawRequest;
use mobile_link::routes;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

/// Whether the desktop found a tool, and the version it reported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Detection {
    NotInstalled,
    Installed { version: Option<String> },
}

impl Detection {
    pub fn is_installed(&self) -> bool {
        matches!(self, Self::Installed { .. })
    }
}

/// GET /rpc/executor/install-status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallStatus {
    pub git: Detection,
    pub agents: HashMap<AgentKind, Detection>,
}

impl InstallStatus {
    pub fn agent(&self, agent: &AgentKind) -> Detection {
        self.agents
            .get(agent)
            .cloned()
            .unwrap_or(Detection::NotInstalled)
    }
}

/// The upstream install guide each missing agent links to (lib/executor-install.ts).
pub fn install_guide(agent: &AgentKind) -> &'static str {
    match agent.raw() {
        "CLAUDE_CODE" => "https://docs.anthropic.com/en/docs/claude-code/overview",
        "CODEX" => "https://developers.openai.com/codex",
        "PI" => "https://www.npmjs.com/package/@earendil-works/pi-coding-agent",
        "ANTIGRAVITY" => "https://antigravity.google/docs/cli/install",
        "HERMES" => "https://hermes-agent.nousresearch.com/docs/",
        "GEMINI" => "https://github.com/google-gemini/gemini-cli",
        "GROK" => "https://x.ai",
        _ => "https://github.com/n-asuy/chro",
    }
}

#[derive(Deserialize)]
struct Executable {
    installed: bool,
    #[serde(default)]
    detected_version: Option<String>,
}

impl Executable {
    fn detection(self) -> Detection {
        if self.installed {
            Detection::Installed {
                version: self.detected_version,
            }
        } else {
            Detection::NotInstalled
        }
    }
}

#[derive(Clone)]
pub struct OnboardingService {
    client: Client,
    ui: UiStateService,
    sessions: SessionsService,
}

impl OnboardingService {
    pub fn new(client: Client, ui: UiStateService, sessions: SessionsService) -> Self {
        Self {
            client,
            ui,
            sessions,
        }
    }

    pub async fn install_status(&self) -> Result<InstallStatus, ApiError> {
        let mut status: HashMap<String, Value> = self
            .client
            .json(RawRequest::route(&routes::EXECUTOR_INSTALL_STATUS, &[]))
            .await?;
        let mut take = |key: &str| {
            status
                .remove(key)
                .and_then(|v| serde_json::from_value::<Executable>(v).ok())
                .map(Executable::detection)
                .unwrap_or(Detection::NotInstalled)
        };
        let agents = [
            ("CLAUDE_CODE", "claude_code"),
            ("CODEX", "codex"),
            ("PI", "pi"),
            ("ANTIGRAVITY", "antigravity"),
            ("HERMES", "hermes"),
            ("GEMINI", "gemini"),
            ("GROK", "grok"),
        ]
        .into_iter()
        .map(|(agent, key)| (AgentKind(agent.into()), take(key)))
        .collect();
        Ok(InstallStatus {
            git: take("git"),
            agents,
        })
    }

    /// The agent new sessions start with; null resets the variant, as
    /// onboarding-flow.tsx sends.
    pub async fn set_default_agent(&self, agent: &AgentKind) -> Result<(), ApiError> {
        /// `UpdateExecutorProfileRequest` with the agent under the desktop's
        /// own name, so an agent a newer desktop added can be chosen.
        #[derive(serde::Serialize)]
        struct DefaultAgent<'a> {
            executor: &'a str,
            variant: Option<String>,
        }
        let body = DefaultAgent {
            executor: agent.raw(),
            variant: None,
        };
        let _: Value = self
            .client
            .json(RawRequest::route(&routes::EXECUTOR_PROFILE_UPDATE, &[]).body(&body))
            .await?;
        self.sessions.set_profile_agent(agent.clone());
        Ok(())
    }

    /// Read fresh from the desktop each time the app checks a newly active host.
    pub async fn is_complete(&self) -> Result<bool, ApiError> {
        let state = self.ui.reload().await?;
        Ok(state.get(keys::ONBOARDING_COMPLETE) == Some(&Value::Bool(true)))
    }

    pub async fn complete(&self) -> Result<(), ApiError> {
        self.ui
            .write(vec![(keys::ONBOARDING_COMPLETE, Some(Value::Bool(true)))])
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::composer::ComposerService;
    use crate::services::projects::ProjectsService;
    use crate::services::ui_state::tests::{client, reply, router, ui_state_desk};
    use mobile_link::client::testing::FakeDesk;
    use serde_json::json;

    #[tokio::test(start_paused = true)]
    async fn detects_tools_sets_the_default_agent_and_shares_the_completion_flag() {
        let desk = FakeDesk::new();
        ui_state_desk(&desk, json!({}));
        let client = client(&desk).await;
        let ui = UiStateService::new(client.clone());
        let projects = ProjectsService::new(client.clone(), ui.clone());
        let composer = ComposerService::new(client.clone(), projects.clone());
        let sessions = SessionsService::new(client.clone(), ui.clone(), projects, composer);
        let onboarding = OnboardingService::new(client, ui.clone(), sessions);
        assert!(!onboarding.is_complete().await.unwrap());
        onboarding.complete().await.unwrap();
        assert!(onboarding.is_complete().await.unwrap());

        let inner = FakeDesk::new();
        inner.answer(|r| match router(r) {
            Some(("GET", "/rpc/executor/install-status")) => reply(
                r,
                200,
                json!({
                    "claude_code": {"installed": true, "detected_version": "2.1.0"},
                    "codex": {"installed": true, "detected_version": null},
                    "pi": {"installed": false, "detected_version": null},
                    "git": {"installed": true, "detected_version": "2.47.0"},
                }),
            ),
            Some(("PUT", "/rpc/executor/profile")) => {
                let executor = r.params["body"]["executor"].clone();
                assert_eq!(
                    r.params["body"],
                    json!({"executor": executor, "variant": null})
                );
                reply(r, 200, json!({"profile": {"executor": executor}}))
            }
            _ => mobile_link::client::testing::default_answer(r),
        });
        let client = crate::services::ui_state::tests::client(&inner).await;
        let ui = UiStateService::new(client.clone());
        let projects = ProjectsService::new(client.clone(), ui.clone());
        let composer = ComposerService::new(client.clone(), projects.clone());
        let sessions = SessionsService::new(client.clone(), ui.clone(), projects, composer);
        let onboarding = OnboardingService::new(client, ui, sessions);
        let status = onboarding.install_status().await.unwrap();
        assert_eq!(
            status.git,
            Detection::Installed {
                version: Some("2.47.0".into())
            }
        );
        assert_eq!(
            status.agent(&AgentKind::claude_code()),
            Detection::Installed {
                version: Some("2.1.0".into())
            }
        );
        assert_eq!(
            status.agent(&AgentKind("CODEX".into())),
            Detection::Installed { version: None }
        );
        // Absent from an older desktop.
        assert_eq!(
            status.agent(&AgentKind("HERMES".into())),
            Detection::NotInstalled
        );
        onboarding
            .set_default_agent(&AgentKind("CODEX".into()))
            .await
            .unwrap();
        // An agent a newer desktop added keeps its name on the way back.
        onboarding
            .set_default_agent(&AgentKind("FUTURE_AGENT".into()))
            .await
            .unwrap();
        let sent: Vec<Value> = inner
            .received("request")
            .into_iter()
            .filter(|r| r.params["method"] == "PUT")
            .map(|r| r.params["body"]["executor"].clone())
            .collect();
        assert_eq!(sent, [json!("CODEX"), json!("FUTURE_AGENT")]);
    }
}
