//! Agent-owned model catalogs shared by the server and picker.
//!
//! [`picker_models`] is the one list both the desktop's model picker and
//! `chro agent list` offer, so the two cannot disagree about which `--model`
//! values exist.
use crate::{BaseCodingAgent, PiModelOption};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Effort values remain strings on the wire/cache so future CLI values survive.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentModelOption {
    pub value: String,
    pub label: String,
    pub executor: BaseCodingAgent,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub effort_levels: Vec<String>,
    #[serde(default)]
    pub default_effort: Option<String>,
    #[serde(default)]
    pub priority: Option<i64>,
    /// `standard` and `fast` when the model offers a fast mode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub speed_modes: Vec<String>,
}

impl AgentModelOption {
    /// A model known only by its id and label, as Antigravity lists them.
    pub fn plain(executor: BaseCodingAgent, value: String, label: String) -> Self {
        Self {
            value,
            label,
            executor,
            description: None,
            effort_levels: Vec::new(),
            default_effort: None,
            priority: None,
            speed_modes: Vec::new(),
        }
    }
}

/// Every effort level a current Claude model accepts.
const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const FAST_SPEEDS: [&str; 2] = ["standard", "fast"];

/// Keep CLI aliases independent of explicit model IDs. An alias can resolve
/// differently depending on the CLI version, provider and account.
pub fn static_models() -> Vec<AgentModelOption> {
    let claude = |value: &str, label: &str, description: &str, fast: bool| AgentModelOption {
        value: value.into(),
        label: label.into(),
        executor: BaseCodingAgent::ClaudeCode,
        description: Some(description.into()),
        effort_levels: CLAUDE_EFFORTS.map(str::to_owned).to_vec(),
        default_effort: None,
        priority: None,
        speed_modes: if fast {
            FAST_SPEEDS.map(str::to_owned).to_vec()
        } else {
            Vec::new()
        },
    };
    // The Gemini CLI resolves these aliases to its current model generation
    // (auto/pro/flash/flash-lite as of 0.50.0), so the list never goes stale
    // on a CLI upgrade.
    let gemini = |value: &str, label: &str, description: &str| AgentModelOption {
        value: value.into(),
        label: label.into(),
        executor: BaseCodingAgent::Gemini,
        description: Some(description.into()),
        effort_levels: Vec::new(),
        default_effort: None,
        priority: None,
        speed_modes: Vec::new(),
    };
    vec![
        claude(
            "fable",
            "Fable",
            "Most capable model for demanding, long-horizon work.",
            true,
        ),
        claude(
            "opus",
            "Opus",
            "Highly capable model for complex agentic coding.",
            true,
        ),
        claude(
            "sonnet",
            "Sonnet",
            "Balanced model for everyday coding.",
            false,
        ),
        claude(
            "haiku",
            "Haiku",
            "Fastest, most cost-efficient model.",
            false,
        ),
        claude(
            "claude-fable-5-2",
            "Fable 5.2",
            "Use Fable 5.2 for long-running tasks.",
            true,
        ),
        // Fast mode on the Opus alias may select 5.5. A pinned 5.6
        // selection must keep its version on standard Claude accounts.
        claude(
            "claude-opus-5-6",
            "Opus 5.6",
            "Use Opus 5.6 for complex coding tasks.",
            false,
        ),
        claude(
            "claude-sonnet-5-6",
            "Sonnet 5.6",
            "Use Sonnet 5.6 for everyday coding.",
            false,
        ),
        claude(
            "claude-haiku-5-5",
            "Haiku 5.5",
            "Use Haiku 5.5 for quick tasks.",
            false,
        ),
        gemini(
            "auto",
            "Gemini Auto",
            "Let the Gemini CLI choose a model for each request.",
        ),
        gemini(
            "pro",
            "Gemini Pro",
            "Latest Pro model, resolved by the Gemini CLI.",
        ),
        gemini(
            "flash",
            "Gemini Flash",
            "Latest Flash model, resolved by the Gemini CLI.",
        ),
        gemini(
            "flash-lite",
            "Gemini Flash Lite",
            "Fastest, most cost-efficient Gemini model.",
        ),
    ]
}

/// Agents whose models come from a catalog the agent itself serves. A
/// fetched catalog for one of them replaces its bundled fallback entirely.
const CATALOG_AGENTS: [BaseCodingAgent; 3] = [
    BaseCodingAgent::Codex,
    BaseCodingAgent::Grok,
    BaseCodingAgent::Antigravity,
];

/// The models the picker offers, one contiguous group per agent: the static
/// aliases and the bundled catalogs (each replaced by `fetched` when that
/// agent's catalog was fetched), grouped in `BaseCodingAgent::ALL` order.
/// Pi's models go last: they are every model of every provider the person
/// configured (hundreds of rows) and would bury the agents after them.
pub fn picker_models(pi: &[PiModelOption], fetched: &[AgentModelOption]) -> Vec<AgentModelOption> {
    let mut models = static_models();
    models.extend(bundled_models());
    for agent in CATALOG_AGENTS {
        if fetched.iter().any(|m| m.executor == agent) {
            models.retain(|m| m.executor != agent);
            models.extend(fetched.iter().filter(|m| m.executor == agent).cloned());
        }
    }
    models.sort_by_key(|model| {
        BaseCodingAgent::ALL
            .iter()
            .position(|agent| *agent == model.executor)
    });
    models.extend(pi.iter().map(|model| AgentModelOption {
        value: model.value.clone(),
        label: model.label.clone(),
        executor: BaseCodingAgent::Pi,
        description: Some(model.provider.clone()),
        effort_levels: Vec::new(),
        default_effort: None,
        priority: None,
        speed_modes: Vec::new(),
    }));
    models
}

pub fn bundled_models() -> Vec<AgentModelOption> {
    serde_json::from_str(include_str!("model_catalog_fallback.json"))
        .expect("bundled model catalog")
}

/// The API normally returns priority order. Sort explicit priorities when a
/// server supplies them; otherwise keep its order (including the default).
pub fn parse_codex_page(value: Value) -> Result<(Vec<AgentModelOption>, Option<String>), String> {
    let entries = value
        .get("data")
        .and_then(Value::as_array)
        .ok_or("missing model data")?;
    let mut models = Vec::new();
    for entry in entries {
        if entry.get("hidden").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let value = entry
            .get("model")
            .or_else(|| entry.get("id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or("missing model id")?;
        models.push(AgentModelOption {
            value: value.into(),
            label: entry
                .get("displayName")
                .and_then(Value::as_str)
                .unwrap_or(value)
                .into(),
            executor: BaseCodingAgent::Codex,
            description: entry
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_owned),
            effort_levels: entry
                .get("supportedReasoningEfforts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|e| {
                    e.get("reasoningEffort")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .collect(),
            default_effort: entry
                .get("defaultReasoningEffort")
                .and_then(Value::as_str)
                .map(str::to_owned),
            priority: entry.get("priority").and_then(Value::as_i64),
            speed_modes: Vec::new(),
        });
    }
    models.sort_by_key(|m| m.priority.unwrap_or(i64::MAX));
    Ok((
        models,
        value
            .get("nextCursor")
            .and_then(Value::as_str)
            .map(str::to_owned),
    ))
}

/// `grok models` is a plain-text command (1.0.30 has no JSON flag).
/// Accept only model rows, never login prompts, headers or arbitrary prose.
pub fn parse_grok_models(output: &str) -> Result<Vec<AgentModelOption>, String> {
    let mut models = Vec::new();
    for line in output.lines() {
        let Some(id) = line
            .split_whitespace()
            .map(|word| word.trim_matches(['*', '•', '│', '|', '(', ')', '[', ']', ':', ',']))
            .find(|id| {
                id.starts_with("grok-")
                    && id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
            })
        else {
            continue;
        };
        if models.iter().any(|m: &AgentModelOption| m.value == id) {
            continue;
        }
        models.push(AgentModelOption {
            value: id.into(),
            label: format!("Grok {}", id.trim_start_matches("grok-")),
            executor: BaseCodingAgent::Grok,
            description: None,
            effort_levels: ["low", "medium", "high", "xhigh"]
                .map(str::to_owned)
                .to_vec(),
            default_effort: None,
            priority: None,
            speed_modes: Vec::new(),
        });
    }
    if models.is_empty() {
        return Err("no Grok model rows".into());
    }
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn codex_order_visibility_efforts_and_unknown_values() {
        let raw = json!({"data": [
            {"id":"later","model":"later","displayName":"Later", "priority":9,
             "supportedReasoningEfforts":[{"reasoningEffort":"future"}], "defaultReasoningEffort":"future"},
            {"id":"hidden","model":"hidden","displayName":"Hidden", "hidden":true},
            {"id":"first","model":"first","displayName":"First", "priority":1,
             "supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"max"}], "defaultReasoningEffort":"low"}
        ]});
        let models = parse_codex_page(raw).unwrap().0;
        assert_eq!(
            models.iter().map(|m| m.value.as_str()).collect::<Vec<_>>(),
            ["first", "later"]
        );
        assert_eq!(models[0].effort_levels, ["low", "max"]);
        assert_eq!(models[0].default_effort.as_deref(), Some("low"));
        assert_eq!(models[1].effort_levels, ["future"]);
        assert!(parse_codex_page(json!({"wrong":[]})).is_err());
    }

    #[test]
    fn fallback_is_current_and_has_per_model_defaults() {
        let models = bundled_models();
        let codex: Vec<_> = models
            .iter()
            .filter(|m| m.executor == crate::BaseCodingAgent::Codex)
            .collect();
        assert_eq!(codex.len(), 9);
        assert_eq!(codex[0].value, "gpt-6.3-astra");
        assert!(codex[0].effort_levels.contains(&"persistent".into()));
        assert_eq!(codex[0].default_effort.as_deref(), Some("medium"));
        assert_eq!(codex[1].value, "gpt-6.2-astra");
        assert_eq!(codex[2].value, "gpt-6.2-sol");
        assert_eq!(codex[1].default_effort.as_deref(), Some("low"));
        assert_eq!(codex[3].value, "gpt-6.1-terra");
        assert!(!codex[1].effort_levels.contains(&"persistent".into()));
        assert!(!codex[7].effort_levels.contains(&"ultra".into()));

        let grok: Vec<_> = models
            .iter()
            .filter(|m| m.executor == crate::BaseCodingAgent::Grok)
            .collect();
        assert_eq!(
            grok.iter().map(|m| m.value.as_str()).collect::<Vec<_>>(),
            ["grok-4.7", "grok-4.6", "grok-4.5"]
        );
    }

    #[test]
    fn a_fetched_catalog_replaces_only_its_own_agents_fallback() {
        let mut fetched = bundled_models();
        fetched.retain(|m| m.executor == crate::BaseCodingAgent::Codex);
        fetched.truncate(1);
        fetched[0].value = "future-sol".into();
        let pi = [PiModelOption {
            value: "local/qwen".into(),
            label: "Qwen".into(),
            provider: "local".into(),
        }];
        let models = picker_models(&pi, &fetched);
        let codex: Vec<_> = models
            .iter()
            .filter(|m| m.executor == crate::BaseCodingAgent::Codex)
            .collect();
        assert_eq!(codex.len(), 1);
        assert_eq!(codex[0].value, "future-sol");
        assert!(models
            .iter()
            .any(|m| m.executor == crate::BaseCodingAgent::Grok));
        assert!(models.iter().any(|m| m.value == "local/qwen"
            && m.executor == crate::BaseCodingAgent::Pi
            && m.description.as_deref() == Some("local")));
        assert!(models.iter().any(|m| m.value == "opus"));
    }

    #[test]
    fn only_claudes_top_models_offer_a_fast_mode() {
        let models = static_models();
        let fast: Vec<_> = models
            .iter()
            .filter(|m| !m.speed_modes.is_empty())
            .map(|m| m.value.as_str())
            .collect();
        assert_eq!(fast, ["fable", "opus", "claude-fable-5-2"]);
        assert!(models
            .iter()
            .filter(|m| m.executor == crate::BaseCodingAgent::Gemini)
            .all(|m| m.effort_levels.is_empty()));
    }

    #[test]
    fn grok_text_preserves_order_and_rejects_login_output() {
        let models =
            parse_grok_models("Available models:\n  grok-4.6 (default)\n  grok-4.5\n").unwrap();
        assert_eq!(
            models.iter().map(|m| m.value.as_str()).collect::<Vec<_>>(),
            ["grok-4.6", "grok-4.5"]
        );
        assert_eq!(models[0].label, "Grok 4.6");
        assert_eq!(
            parse_grok_models("Grok Future (grok-99.1)\n").unwrap()[0].value,
            "grok-99.1"
        );
        assert!(parse_grok_models("Please run grok login").is_err());
    }
}
