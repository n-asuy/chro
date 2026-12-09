//! The agents chro can run, the models each offers, and the MCP servers they
//! reach.

use axum::extract::{Path, Query, State};
use executors::{ExecutorInstallInfo, ExecutorInstallStatusResult};
use server_contract::{
    model_catalog::{picker_models, AgentModelOption},
    operator::api::{AgentList, AgentListQuery, AgentView, McpServerView, McpStatus, ModelView},
    BaseCodingAgent, PiModelOption,
};

use super::{V1Error, V1Result, V1};
use crate::{routes::rpc::config::served_catalogs, AppState};

/// Agent named on the command line, as `--agent` takes it.
pub(crate) fn parse(name: &str) -> Result<BaseCodingAgent, V1Error> {
    let normalized = name.trim().to_ascii_lowercase().replace('_', "-");
    let canonical = match normalized.as_str() {
        "claude-code" => "claude",
        "agy" => "antigravity",
        other => other,
    };
    BaseCodingAgent::from_cli_name(canonical).ok_or_else(|| {
        V1Error::invalid(format!(
            "unknown agent '{name}'; use {}",
            BaseCodingAgent::ALL
                .map(BaseCodingAgent::cli_name)
                .join(", ")
        ))
    })
}

/// The executor crate's agent with the same name.
pub(crate) fn executor(agent: BaseCodingAgent) -> executors::BaseCodingAgent {
    serde_json::from_value(serde_json::to_value(agent).expect("agent serializes"))
        .expect("the executor and wire agent enums name the same agents")
}

fn wire(agent: executors::BaseCodingAgent) -> BaseCodingAgent {
    serde_json::from_value(serde_json::to_value(agent).expect("agent serializes"))
        .expect("the executor and wire agent enums name the same agents")
}

fn install_info(
    status: &ExecutorInstallStatusResult,
    agent: BaseCodingAgent,
) -> &ExecutorInstallInfo {
    match agent {
        BaseCodingAgent::ClaudeCode => &status.claude_code,
        BaseCodingAgent::Codex => &status.codex,
        BaseCodingAgent::Pi => &status.pi,
        BaseCodingAgent::Gemini => &status.gemini,
        BaseCodingAgent::Grok => &status.grok,
        BaseCodingAgent::Antigravity => &status.antigravity,
        BaseCodingAgent::Hermes => &status.hermes,
    }
}

fn model_view(model: AgentModelOption) -> ModelView {
    ModelView {
        id: model.value,
        label: model.label,
        description: model.description,
        efforts: model.effort_levels,
        default_effort: model.default_effort,
    }
}

/// Every agent with the models the desktop's picker offers for it.
pub(crate) async fn list(
    State(state): State<AppState>,
    Query(query): Query<AgentListQuery>,
) -> V1Result<AgentList> {
    let (install, mut fetched, antigravity, pi) = tokio::join!(
        executors::get_install_status_all(),
        served_catalogs(&state, query.refresh),
        executors::list_antigravity_models(),
        executors::list_pi_models(),
    );
    fetched.extend(antigravity.into_iter().map(|model| {
        AgentModelOption::plain(BaseCodingAgent::Antigravity, model.value, model.label)
    }));
    let pi: Vec<PiModelOption> = pi
        .unwrap_or_default()
        .into_iter()
        .map(|model| PiModelOption {
            value: model.value,
            label: model.label,
            provider: model.provider,
        })
        .collect();
    let models = picker_models(&pi, &fetched);
    let default_agent = wire(
        state
            .runtime()
            .current_config()
            .await
            .executor_profile
            .executor,
    );
    Ok(V1(AgentList {
        default_agent: default_agent.cli_name().to_string(),
        agents: BaseCodingAgent::ALL
            .into_iter()
            .map(|agent| {
                let info = install_info(&install, agent);
                AgentView {
                    name: agent.cli_name().to_string(),
                    label: agent.label().to_string(),
                    installed: info.installed,
                    version: info.detected_version.clone(),
                    models: models
                        .iter()
                        .filter(|model| model.executor == agent)
                        .cloned()
                        .map(model_view)
                        .collect(),
                }
            })
            .collect(),
    }))
}

/// The MCP servers an agent is configured with, asked of the agent itself.
pub(crate) async fn mcp(Path(name): Path<String>) -> V1Result<McpStatus> {
    let agent = parse(&name)?;
    let status = executors::check_mcp_status(executor(agent)).await;
    Ok(V1(McpStatus {
        agent: agent.cli_name().to_string(),
        ok: status.ok,
        servers: status
            .servers
            .into_iter()
            .map(|server| McpServerView {
                name: server.name,
                connected: server.connected,
                command: server.command,
            })
            .collect(),
        error: status.error,
        message: status.message,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use server_contract::operator::ErrorCode;

    #[test]
    fn agent_names_accept_the_spellings_people_use() {
        for name in ["claude", "Claude-Code", "claude_code"] {
            assert_eq!(parse(name).unwrap(), BaseCodingAgent::ClaudeCode);
        }
        assert_eq!(parse("agy").unwrap(), BaseCodingAgent::Antigravity);
        for agent in BaseCodingAgent::ALL {
            assert_eq!(parse(agent.cli_name()).unwrap(), agent);
            assert_eq!(wire(executor(agent)), agent);
        }
        let unknown = parse("gpt").unwrap_err();
        assert_eq!(unknown.0.code, ErrorCode::InvalidRequest);
        assert!(
            unknown.0.message.contains("hermes"),
            "{}",
            unknown.0.message
        );
    }

    #[tokio::test]
    async fn every_agent_is_listed_with_the_pickers_models() {
        let app = crate::test_support::app().await;
        let V1(list) = list(State(app.state.clone()), Query(AgentListQuery::default()))
            .await
            .unwrap();
        let names: Vec<_> = list.agents.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(
            names,
            BaseCodingAgent::ALL.map(BaseCodingAgent::cli_name).to_vec()
        );
        assert!(names.contains(&list.default_agent.as_str()));
        let claude = &list.agents[0];
        assert_eq!(claude.label, "Claude Code");
        let opus = claude.models.iter().find(|m| m.id == "opus").unwrap();
        assert_eq!(opus.efforts, ["low", "medium", "high", "xhigh", "max"]);
        let codex = list.agents.iter().find(|a| a.name == "codex").unwrap();
        assert!(!codex.models.is_empty());
        let hermes = list.agents.iter().find(|a| a.name == "hermes").unwrap();
        assert!(hermes.models.is_empty());
    }
}
