//! Pure executor/model capability projection ported from the pinned desktop UI.
//!
//! The composer is model-first: every model carries the runtime that executes
//! it, while effort and speed are capability axes exposed only by models that
//! support them. Keeping this logic outside the GPUI view prevents payload and
//! label behavior from drifting between the pill and the `@` palette.

use backend_protocol::{
    BaseCodingAgent, ExecutorProfileId, PiModelOption, ReasoningEffort, SpeedMode,
    UpdateExecutorProfileRequest,
};

pub const DEFAULT_LABEL: &str = "Default";

/// Grok's reasoning effort scale.
#[cfg(test)]
const EFFORT_LEVELS: &[ReasoningEffort] = &[
    ReasoningEffort::Low,
    ReasoningEffort::Medium,
    ReasoningEffort::High,
    ReasoningEffort::Xhigh,
];
// Effort levels as each CLI's model catalog advertises them. Every current
// Claude model accepts `--effort` up to `max`; Codex models go up to `max`, and
// all but the Luna tier also accept `ultra`.
const MAX_EFFORT_LEVELS: &[ReasoningEffort] = &[
    ReasoningEffort::Low,
    ReasoningEffort::Medium,
    ReasoningEffort::High,
    ReasoningEffort::Xhigh,
    ReasoningEffort::Max,
];
#[cfg(test)]
const ULTRA_EFFORT_LEVELS: &[ReasoningEffort] = &[
    ReasoningEffort::Low,
    ReasoningEffort::Medium,
    ReasoningEffort::High,
    ReasoningEffort::Xhigh,
    ReasoningEffort::Max,
    ReasoningEffort::Ultra,
];
#[cfg(test)]
const PERSISTENT_EFFORT_LEVELS: &[ReasoningEffort] = &[
    ReasoningEffort::Low,
    ReasoningEffort::Medium,
    ReasoningEffort::High,
    ReasoningEffort::Xhigh,
    ReasoningEffort::Max,
    ReasoningEffort::Ultra,
    ReasoningEffort::Persistent,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelOption {
    pub value: String,
    pub label: String,
    pub executor: BaseCodingAgent,
    pub description: Option<String>,
    pub effort_levels: Vec<ReasoningEffort>,
    pub default_effort: Option<ReasoningEffort>,
    pub speed_modes: Vec<SpeedMode>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutorSettingLocks {
    pub runtime_locked: bool,
    pub model_locked: bool,
}

pub fn resolve_locks(has_task_run: bool, is_sending: bool) -> ExecutorSettingLocks {
    ExecutorSettingLocks {
        runtime_locked: has_task_run || is_sending,
        model_locked: is_sending,
    }
}

pub fn picker_enabled(has_executors: bool, locks: ExecutorSettingLocks) -> bool {
    has_executors && !(locks.runtime_locked && locks.model_locked)
}

/// Runtimes a cloud machine can run: its image carries these CLIs. Hermes
/// needs the person's own gateway and Antigravity a desktop install; Gemini
/// and Grok are not in the image. All of them run only on this computer.
pub fn runs_in_cloud(executor: BaseCodingAgent) -> bool {
    matches!(
        executor,
        BaseCodingAgent::ClaudeCode | BaseCodingAgent::Codex | BaseCodingAgent::Pi
    )
}

/// Whether a runtime, or a model it runs, is offered: a session going to
/// Cloud can only pick an agent the cloud image carries.
pub fn offered(executor: BaseCodingAgent, cloud_chosen: bool) -> bool {
    !cloud_chosen || runs_in_cloud(executor)
}

/// The profile's agent label when that agent cannot run in Cloud, for the
/// location controls to name why Cloud is unavailable.
pub fn local_only_agent_label(profile: &ExecutorProfileId) -> Option<&'static str> {
    (!runs_in_cloud(profile.executor)).then(|| runtime_label(profile.executor))
}

pub fn runtime_label(executor: BaseCodingAgent) -> &'static str {
    executor.label()
}

/// Models without a fetched catalog: the static aliases plus the bundled
/// catalogs (the picker before any agent has answered).
#[cfg(test)]
pub fn static_models() -> Vec<ModelOption> {
    with_catalog(&[], &[])
}

fn model_option(model: server_contract::model_catalog::AgentModelOption) -> ModelOption {
    fn wire<T: serde::de::DeserializeOwned>(value: String) -> Option<T> {
        serde_json::from_value(serde_json::Value::String(value)).ok()
    }
    ModelOption {
        value: model.value,
        label: model.label,
        executor: model.executor,
        description: model.description,
        effort_levels: model.effort_levels.into_iter().filter_map(wire).collect(),
        default_effort: model.default_effort.and_then(wire),
        speed_modes: model.speed_modes.into_iter().filter_map(wire).collect(),
    }
}

/// Every model the picker offers, one contiguous group per runtime (see
/// [`server_contract::model_catalog::picker_models`], which also answers
/// `chro agent list`).
pub fn with_catalog(
    pi_models: &[PiModelOption],
    catalog: &[server_contract::model_catalog::AgentModelOption],
) -> Vec<ModelOption> {
    server_contract::model_catalog::picker_models(pi_models, catalog)
        .into_iter()
        .map(model_option)
        .collect()
}

/// One row of the model picker's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelPickerRow {
    /// A provider section inside a runtime that fronts several providers.
    Heading(String),
    Model(ModelOption),
}

/// The picker's runtime rail: each runtime with at least one model, once, in
/// the order `with_catalog` groups them.
pub fn picker_runtimes(models: &[ModelOption]) -> Vec<BaseCodingAgent> {
    let mut runtimes = Vec::new();
    for model in models {
        if !runtimes.contains(&model.executor) {
            runtimes.push(model.executor);
        }
    }
    runtimes
}

/// The picker's list. With no query it is the selected runtime's models (Pi's
/// split into provider sections); a query searches every runtime at once.
pub fn picker_rows(
    models: &[ModelOption],
    runtime: BaseCodingAgent,
    query: &str,
) -> Vec<ModelPickerRow> {
    if !query.trim().is_empty() {
        return models
            .iter()
            .filter(|model| model_matches_query(model, query))
            .cloned()
            .map(ModelPickerRow::Model)
            .collect();
    }
    let mut rows = Vec::new();
    let mut provider = None;
    for model in models.iter().filter(|model| model.executor == runtime) {
        if runtime == BaseCodingAgent::Pi && provider != model.description.as_ref() {
            provider = model.description.as_ref();
            rows.push(ModelPickerRow::Heading(
                provider.cloned().unwrap_or_default(),
            ));
        }
        rows.push(ModelPickerRow::Model(model.clone()));
    }
    rows
}

/// Every whitespace-separated word must appear in the model's label, id,
/// description (Pi's provider) or runtime name, case-insensitively.
pub fn model_matches_query(model: &ModelOption, query: &str) -> bool {
    let haystack = format!(
        "{} {} {} {}",
        model.label,
        model.value,
        model.description.as_deref().unwrap_or_default(),
        runtime_label(model.executor)
    )
    .to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| haystack.contains(word))
}

#[cfg(test)]
pub fn models_for(executor: BaseCodingAgent, pi_models: &[PiModelOption]) -> Vec<ModelOption> {
    with_catalog(pi_models, &[])
        .into_iter()
        .filter(|model| model.executor == executor)
        .collect()
}

/// The profile a session tab runs and displays.
///
/// A session is answered by the runtime its task last ran with, so that profile
/// wins over the workspace default: a Codex session must not present itself as
/// Claude Code just because the tab was opened after the run started. A pick
/// made in the composer overrides both, and a task that has never run has only
/// the workspace default to fall back on.
pub fn session_profile<'a>(
    tab_override: Option<&'a ExecutorProfileId>,
    task: Option<&'a ExecutorProfileId>,
    global_default: Option<&'a ExecutorProfileId>,
) -> Option<&'a ExecutorProfileId> {
    tab_override.or(task).or(global_default)
}

pub fn selected_model<'a>(
    profile: &ExecutorProfileId,
    models: &'a [ModelOption],
) -> Option<&'a ModelOption> {
    let value = profile.model.as_deref()?;
    models
        .iter()
        .find(|model| model.executor == profile.executor && model.value == value)
}

pub fn model_label(profile: &ExecutorProfileId, models: &[ModelOption]) -> String {
    profile.model.as_ref().map_or_else(
        || DEFAULT_LABEL.into(),
        |value| {
            selected_model(profile, models)
                .map(|model| model.label.clone())
                .unwrap_or_else(|| value.clone())
        },
    )
}

pub fn reasoning_options(
    profile: &ExecutorProfileId,
    models: &[ModelOption],
) -> Vec<ReasoningEffort> {
    if let Some(model) = selected_model(profile, models) {
        return model.effort_levels.to_vec();
    }
    // The CLI picks the default model, so offer only the levels every model of
    // that runtime accepts.
    match profile.executor {
        BaseCodingAgent::ClaudeCode => MAX_EFFORT_LEVELS.to_vec(),
        BaseCodingAgent::Codex | BaseCodingAgent::Grok => {
            let mut runtime_models = models.iter().filter(|m| m.executor == profile.executor);
            let Some(first) = runtime_models.next() else {
                return Vec::new();
            };
            let mut common = first.effort_levels.clone();
            for model in runtime_models {
                common.retain(|e| model.effort_levels.contains(e));
            }
            common
        }
        BaseCodingAgent::Pi
        | BaseCodingAgent::Gemini
        | BaseCodingAgent::Antigravity
        | BaseCodingAgent::Hermes => Vec::new(),
    }
}

pub fn speed_options(profile: &ExecutorProfileId, models: &[ModelOption]) -> Vec<SpeedMode> {
    selected_model(profile, models)
        .map(|model| model.speed_modes.clone())
        .unwrap_or_default()
}

pub fn profile_reasoning_label(profile: &ExecutorProfileId, models: &[ModelOption]) -> String {
    if let Some(effort) = profile.reasoning_effort.as_ref() {
        return reasoning_label(Some(effort)).into();
    }
    selected_model(profile, models)
        .and_then(|m| m.default_effort.as_ref())
        .map_or_else(
            || DEFAULT_LABEL.into(),
            |default| format!("Default ({})", reasoning_label(Some(default))),
        )
}

pub fn reasoning_label(value: Option<&ReasoningEffort>) -> &'static str {
    match value {
        None => DEFAULT_LABEL,
        Some(ReasoningEffort::Low) => "Low",
        Some(ReasoningEffort::Medium) => "Medium",
        Some(ReasoningEffort::High) => "High",
        Some(ReasoningEffort::Xhigh) => "Extra High",
        Some(ReasoningEffort::Max) => "Max",
        Some(ReasoningEffort::Ultra) => "Ultra",
        Some(ReasoningEffort::Persistent) => "Persistent",
    }
}

pub fn speed_label(value: Option<SpeedMode>) -> &'static str {
    match value {
        None | Some(SpeedMode::Standard) => DEFAULT_LABEL,
        Some(SpeedMode::Fast) => "Fast",
    }
}

pub fn pill_labels(
    profile: &ExecutorProfileId,
    models: &[ModelOption],
) -> (String, Option<String>) {
    let model = model_label(profile, models);
    let primary = if model == DEFAULT_LABEL {
        runtime_label(profile.executor).into()
    } else {
        model
    };
    let mut secondary = Vec::new();
    if !reasoning_options(profile, models).is_empty() {
        if let Some(value) = profile.reasoning_effort.as_ref() {
            secondary.push(reasoning_label(Some(value)).to_string());
        }
    }
    if !speed_options(profile, models).is_empty() && profile.speed == Some(SpeedMode::Fast) {
        secondary.push("Fast".into());
    }
    (
        primary,
        (!secondary.is_empty()).then(|| secondary.join(" · ")),
    )
}

/// Keep only the effort and speed overrides the profile's model supports, so
/// picking a model with a narrower capability set never sends a value its CLI
/// rejects.
fn retain_supported_overrides(
    mut profile: ExecutorProfileId,
    model: &ModelOption,
) -> ExecutorProfileId {
    if !profile
        .reasoning_effort
        .as_ref()
        .is_some_and(|effort| model.effort_levels.contains(effort))
    {
        profile.reasoning_effort = None;
    }
    if !profile
        .speed
        .is_some_and(|speed| model.speed_modes.contains(&speed))
    {
        profile.speed = None;
    }
    profile
}

pub fn select_model(
    current: &ExecutorProfileId,
    global_default: &ExecutorProfileId,
    model: &ModelOption,
    locks: ExecutorSettingLocks,
) -> ExecutorProfileId {
    if locks.model_locked || (locks.runtime_locked && model.executor != current.executor) {
        return current.clone();
    }
    if current.executor == model.executor {
        return retain_supported_overrides(
            ExecutorProfileId {
                executor: model.executor,
                variant: current.variant.clone(),
                model: Some(model.value.clone()),
                reasoning_effort: current.reasoning_effort.clone(),
                speed: current.speed,
            },
            model,
        );
    }
    ExecutorProfileId {
        executor: model.executor,
        variant: (global_default.executor == model.executor)
            .then(|| global_default.variant.clone())
            .flatten(),
        model: Some(model.value.clone()),
        reasoning_effort: None,
        speed: None,
    }
}

/// The update that makes `model` the default model (`None`: the agent picks).
/// The default reasoning level is kept only when the new model accepts it.
pub fn default_model_update(
    current: &ExecutorProfileId,
    model: Option<String>,
    models: &[ModelOption],
) -> UpdateExecutorProfileRequest {
    let next = ExecutorProfileId {
        model: model.clone(),
        ..current.clone()
    };
    let reasoning_effort = current
        .reasoning_effort
        .clone()
        .filter(|effort| reasoning_options(&next, models).contains(effort));
    UpdateExecutorProfileRequest {
        model: Some(model),
        reasoning_effort: Some(reasoning_effort),
        ..UpdateExecutorProfileRequest::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_default_model_keeps_a_reasoning_level_it_accepts() {
        let models = with_catalog(&[], &server_contract::model_catalog::bundled_models());
        let codex: Vec<_> = models
            .iter()
            .filter(|m| m.executor == BaseCodingAgent::Codex)
            .collect();
        let target = codex[0];
        let accepted = target.effort_levels[0].clone();
        let mut current = profile(BaseCodingAgent::Codex, None);
        current.reasoning_effort = Some(accepted.clone());

        let update = default_model_update(&current, Some(target.value.clone()), &models);
        assert_eq!(update.executor, None);
        assert_eq!(update.model, Some(Some(target.value.clone())));
        assert_eq!(update.reasoning_effort, Some(Some(accepted)));
    }

    #[test]
    fn a_new_default_model_drops_a_reasoning_level_it_rejects() {
        let mut catalog = server_contract::model_catalog::bundled_models();
        catalog.retain(|m| m.executor == BaseCodingAgent::Codex);
        catalog.truncate(1);
        catalog[0].value = "low-only".into();
        catalog[0].effort_levels = vec!["low".into()];
        let models = with_catalog(&[], &catalog);
        let mut current = profile(BaseCodingAgent::Codex, None);
        current.reasoning_effort = Some(ReasoningEffort::Xhigh);

        let update = default_model_update(&current, Some("low-only".into()), &models);
        assert_eq!(update.reasoning_effort, Some(None));
    }

    #[test]
    fn returning_to_the_agents_own_model_clears_the_model() {
        let models = with_catalog(&[], &server_contract::model_catalog::bundled_models());
        let mut current = profile(BaseCodingAgent::ClaudeCode, Some("opus"));
        current.reasoning_effort = Some(ReasoningEffort::High);

        let update = default_model_update(&current, None, &models);
        assert_eq!(update.model, Some(None));
        assert_eq!(update.reasoning_effort, Some(Some(ReasoningEffort::High)));
    }

    fn profile(executor: BaseCodingAgent, model: Option<&str>) -> ExecutorProfileId {
        ExecutorProfileId {
            executor,
            variant: Some("DEFAULT".into()),
            model: model.map(str::to_string),
            reasoning_effort: None,
            speed: None,
        }
    }

    #[test]
    fn dynamic_catalog_replaces_fallback_and_unknown_sessions_keep_their_id() {
        let mut catalog = server_contract::model_catalog::bundled_models();
        catalog.retain(|m| m.executor == BaseCodingAgent::Codex);
        catalog.truncate(1);
        catalog[0].value = "future-sol".into();
        catalog[0].label = "Future Sol".into();
        catalog[0].effort_levels = vec!["low".into(), "future-effort".into()];
        catalog[0].default_effort = Some("low".into());
        let models = with_catalog(&[], &catalog);
        assert_eq!(
            models
                .iter()
                .filter(|m| m.executor == BaseCodingAgent::Codex)
                .count(),
            1
        );
        let future = profile(BaseCodingAgent::Codex, Some("future-sol"));
        assert_eq!(reasoning_options(&future, &models), [ReasoningEffort::Low]);
        assert_eq!(profile_reasoning_label(&future, &models), "Default (Low)");
        let mut stored = profile(BaseCodingAgent::Codex, Some("retired-model"));
        stored.reasoning_effort = Some(ReasoningEffort::Ultra);
        assert_eq!(model_label(&stored, &models), "retired-model");
        assert_eq!(stored.model.as_deref(), Some("retired-model"));
        assert_eq!(stored.reasoning_effort, Some(ReasoningEffort::Ultra));
        assert!(selected_model(&stored, &models).is_none());
    }

    #[test]
    fn lock_matrix_matches_the_pinned_session_domain() {
        assert_eq!(
            resolve_locks(false, false),
            ExecutorSettingLocks {
                runtime_locked: false,
                model_locked: false
            }
        );
        assert_eq!(
            resolve_locks(true, false),
            ExecutorSettingLocks {
                runtime_locked: true,
                model_locked: false
            }
        );
        assert_eq!(
            resolve_locks(true, true),
            ExecutorSettingLocks {
                runtime_locked: true,
                model_locked: true
            }
        );
    }

    #[test]
    fn picker_requires_executors_and_one_editable_axis() {
        assert!(!picker_enabled(false, resolve_locks(false, false)));
        assert!(picker_enabled(true, resolve_locks(false, false)));
        assert!(picker_enabled(true, resolve_locks(true, false)));
        assert!(!picker_enabled(true, resolve_locks(true, true)));
    }

    #[test]
    fn model_capabilities_and_labels_match_the_pinned_catalog() {
        let models = static_models();
        let mut codex = profile(BaseCodingAgent::Codex, None);
        assert_eq!(reasoning_options(&codex, &models), MAX_EFFORT_LEVELS);
        codex.model = Some("gpt-6.1-terra".into());
        codex.reasoning_effort = Some(ReasoningEffort::Xhigh);
        assert_eq!(
            pill_labels(&codex, &models),
            ("GPT-6.1 Terra".into(), Some("Extra High".into()))
        );

        let opus = profile(BaseCodingAgent::ClaudeCode, Some("opus"));
        assert_eq!(
            speed_options(&opus, &models),
            [SpeedMode::Standard, SpeedMode::Fast]
        );
    }

    #[test]
    fn codex_lists_models_in_the_codex_catalog_order() {
        let codex = models_for(BaseCodingAgent::Codex, &[]);
        assert_eq!(
            codex
                .iter()
                .map(|model| model.value.as_str())
                .collect::<Vec<_>>(),
            [
                "gpt-6.3-astra",
                "gpt-6.2-astra",
                "gpt-6.2-sol",
                "gpt-6.1-terra",
                "gpt-6.1-sol",
                "gpt-6-astra",
                "gpt-6-sol",
                "gpt-6-luna",
                "gpt-5.6-luna"
            ]
        );

        let models = static_models();
        let astra = profile(BaseCodingAgent::Codex, Some("gpt-6.3-astra"));
        assert_eq!(model_label(&astra, &models), "GPT-6.3-Astra");
        assert_eq!(reasoning_options(&astra, &models), PERSISTENT_EFFORT_LEVELS);

        let mut profile = profile(BaseCodingAgent::Codex, Some("gpt-6.2-sol"));
        assert_eq!(model_label(&profile, &models), "GPT-6.2-Sol");
        assert_eq!(reasoning_options(&profile, &models), ULTRA_EFFORT_LEVELS);
        assert!(speed_options(&profile, &models).is_empty());

        profile.reasoning_effort = Some(ReasoningEffort::Xhigh);
        assert_eq!(
            pill_labels(&profile, &models),
            ("GPT-6.2-Sol".into(), Some("Extra High".into()))
        );
    }

    #[test]
    fn alias_resolution_picker_labels_only_claim_the_family() {
        let claude = models_for(BaseCodingAgent::ClaudeCode, &[]);
        assert_eq!(
            claude
                .iter()
                .filter(|model| !model.value.starts_with("claude-"))
                .map(|model| model.label.as_str())
                .collect::<Vec<_>>(),
            ["Fable", "Opus", "Sonnet", "Haiku"]
        );
    }

    #[test]
    fn versioned_picks_are_searchable_and_keep_their_exact_cli_ids() {
        let models = static_models();
        for (query, id) in [
            ("Fable 5.2", "claude-fable-5-2"),
            ("Opus 5.6", "claude-opus-5-6"),
            ("Sonnet 5.6", "claude-sonnet-5-6"),
            ("Haiku 5.5", "claude-haiku-5-5"),
        ] {
            let rows = picker_rows(&models, BaseCodingAgent::ClaudeCode, query);
            assert!(matches!(rows.as_slice(), [ModelPickerRow::Model(m)] if m.value == id));
            let selected = profile(BaseCodingAgent::ClaudeCode, Some(id));
            assert_eq!(model_label(&selected, &models), query);
            assert_eq!(reasoning_options(&selected, &models), MAX_EFFORT_LEVELS);
        }
        let auto = profile(BaseCodingAgent::Gemini, Some("auto"));
        assert_eq!(model_label(&auto, &models), "Gemini Auto");
        assert!(reasoning_options(&auto, &models).is_empty());
    }

    #[test]
    fn a_session_shows_the_runtime_its_task_ran_with() {
        let global = profile(BaseCodingAgent::ClaudeCode, None);
        let task = profile(BaseCodingAgent::Codex, Some("gpt-6-astra"));
        let picked = profile(BaseCodingAgent::Codex, Some("gpt-5.6-sol"));

        // A tab opened onto a running session has no pick of its own yet, and
        // the workspace default must not speak for the session.
        assert_eq!(
            session_profile(None, Some(&task), Some(&global)),
            Some(&task)
        );
        assert_eq!(
            session_profile(Some(&picked), Some(&task), Some(&global)),
            Some(&picked)
        );
        assert_eq!(session_profile(None, None, Some(&global)), Some(&global));
        assert_eq!(session_profile(None, None, None), None);
    }

    #[test]
    fn claude_offers_the_fable_alias_first() {
        let claude = models_for(BaseCodingAgent::ClaudeCode, &[]);
        assert_eq!(
            claude
                .first()
                .map(|model| (model.value.as_str(), model.label.as_str())),
            Some(("fable", "Fable"))
        );
        let fable = profile(BaseCodingAgent::ClaudeCode, Some("fable"));
        let models = static_models();
        assert_eq!(
            speed_options(&fable, &models),
            [SpeedMode::Standard, SpeedMode::Fast]
        );
    }

    #[test]
    fn every_claude_model_and_its_default_offer_effort_up_to_max() {
        let models = static_models();
        for model in ["fable", "opus", "sonnet", "haiku"] {
            let claude = profile(BaseCodingAgent::ClaudeCode, Some(model));
            assert_eq!(reasoning_options(&claude, &models), MAX_EFFORT_LEVELS);
        }
        let default = profile(BaseCodingAgent::ClaudeCode, None);
        assert_eq!(reasoning_options(&default, &models), MAX_EFFORT_LEVELS);
        assert!(reasoning_options(&profile(BaseCodingAgent::Pi, None), &models).is_empty());
    }

    #[test]
    fn ultra_is_offered_only_on_the_codex_models_whose_catalog_lists_it() {
        let models = static_models();
        let astra = profile(BaseCodingAgent::Codex, Some("gpt-6.3-astra"));
        assert_eq!(reasoning_options(&astra, &models), PERSISTENT_EFFORT_LEVELS);
        let sol = profile(BaseCodingAgent::Codex, Some("gpt-6.2-sol"));
        assert_eq!(reasoning_options(&sol, &models), ULTRA_EFFORT_LEVELS);
        let luna = profile(BaseCodingAgent::Codex, Some("gpt-6-luna"));
        assert_eq!(reasoning_options(&luna, &models), MAX_EFFORT_LEVELS);
        // Grok's own scale stops at xhigh.
        let grok = profile(BaseCodingAgent::Grok, Some("grok-4.7"));
        assert_eq!(reasoning_options(&grok, &models), EFFORT_LEVELS);
    }

    #[test]
    fn the_new_effort_levels_have_labels() {
        assert_eq!(reasoning_label(Some(&ReasoningEffort::Max)), "Max");
        assert_eq!(reasoning_label(Some(&ReasoningEffort::Ultra)), "Ultra");
        assert_eq!(
            reasoning_label(Some(&ReasoningEffort::Persistent)),
            "Persistent"
        );
    }

    #[test]
    fn picking_a_narrower_model_drops_overrides_it_would_reject() {
        let models = static_models();
        let find = |value: &str| models.iter().find(|model| model.value == value).unwrap();
        let default = profile(BaseCodingAgent::ClaudeCode, None);

        let mut astra = profile(BaseCodingAgent::Codex, Some("gpt-6.3-astra"));
        astra.reasoning_effort = Some(ReasoningEffort::Persistent);
        let sol = select_model(
            &astra,
            &default,
            find("gpt-6.2-sol"),
            resolve_locks(false, false),
        );
        assert_eq!(sol.reasoning_effort, None);

        let mut codex = profile(BaseCodingAgent::Codex, Some("gpt-6.2-sol"));
        codex.reasoning_effort = Some(ReasoningEffort::Ultra);
        let luna = select_model(
            &codex,
            &default,
            find("gpt-6-luna"),
            resolve_locks(false, false),
        );
        assert_eq!(luna.reasoning_effort, None);

        let mut opus = profile(BaseCodingAgent::ClaudeCode, Some("opus"));
        opus.reasoning_effort = Some(ReasoningEffort::Max);
        opus.speed = Some(SpeedMode::Fast);
        let sonnet = select_model(&opus, &default, find("sonnet"), resolve_locks(false, false));
        assert_eq!(sonnet.reasoning_effort, Some(ReasoningEffort::Max));
        assert_eq!(sonnet.speed, None);
    }

    #[test]
    fn cross_runtime_model_pick_resets_runtime_specific_overrides() {
        let models = static_models();
        let mut current = profile(BaseCodingAgent::Codex, Some("gpt-5.6-terra"));
        current.reasoning_effort = Some(ReasoningEffort::High);
        let default = profile(BaseCodingAgent::ClaudeCode, None);
        let opus = models.iter().find(|model| model.value == "opus").unwrap();
        let selected = select_model(&current, &default, opus, resolve_locks(false, false));
        assert_eq!(selected.executor, BaseCodingAgent::ClaudeCode);
        assert_eq!(selected.variant.as_deref(), Some("DEFAULT"));
        assert_eq!(selected.model.as_deref(), Some("opus"));
        assert_eq!(selected.reasoning_effort, None);
        assert_eq!(selected.speed, None);

        assert_eq!(
            select_model(&current, &default, opus, resolve_locks(true, false)),
            current
        );
    }
}

#[cfg(test)]
mod added_agent_tests {
    use super::*;
    fn new_profile(executor: BaseCodingAgent) -> ExecutorProfileId {
        ExecutorProfileId {
            executor,
            variant: None,
            model: None,
            reasoning_effort: None,
            speed: None,
        }
    }
    #[test]
    fn fetched_catalogs_keep_their_runtime_slot_ahead_of_the_pi_provider_list() {
        let pi_models: Vec<_> = (0..452)
            .map(|i| PiModelOption {
                value: format!("openai-codex/model-{i}"),
                label: format!("Model {i}"),
                provider: "openai-codex".into(),
            })
            .collect();
        let catalog = server_contract::model_catalog::bundled_models();
        let order: Vec<_> = with_catalog(&pi_models, &catalog)
            .into_iter()
            .map(|model| model.executor)
            .fold(Vec::new(), |mut runs, executor| {
                if runs.last() != Some(&executor) {
                    runs.push(executor);
                }
                runs
            });
        assert_eq!(
            order,
            [
                BaseCodingAgent::ClaudeCode,
                BaseCodingAgent::Codex,
                BaseCodingAgent::Gemini,
                BaseCodingAgent::Grok,
                BaseCodingAgent::Pi,
            ]
        );
    }

    fn pi(value: &str, provider: &str) -> PiModelOption {
        PiModelOption {
            value: value.into(),
            label: value.into(),
            provider: provider.into(),
        }
    }

    fn row_names(rows: &[ModelPickerRow]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                ModelPickerRow::Heading(provider) => format!("# {provider}"),
                ModelPickerRow::Model(model) => model.value.clone(),
            })
            .collect()
    }

    #[test]
    fn the_rail_lists_each_runtime_that_has_models_once_in_list_order() {
        let models = with_catalog(&[pi("a/one", "a")], &[]);
        assert_eq!(
            picker_runtimes(&models),
            [
                BaseCodingAgent::ClaudeCode,
                BaseCodingAgent::Codex,
                BaseCodingAgent::Gemini,
                BaseCodingAgent::Grok,
                BaseCodingAgent::Pi,
            ]
        );
    }

    #[test]
    fn an_empty_query_shows_only_the_selected_runtime() {
        let models = with_catalog(&[pi("a/one", "a")], &[]);
        let rows = picker_rows(&models, BaseCodingAgent::Codex, "");
        assert!(!rows.is_empty());
        assert!(rows.iter().all(
            |row| matches!(row, ModelPickerRow::Model(m) if m.executor == BaseCodingAgent::Codex)
        ));
    }

    #[test]
    fn the_pi_list_is_sectioned_by_provider() {
        let models = with_catalog(
            &[
                pi("anthropic/opus", "anthropic"),
                pi("anthropic/sonnet", "anthropic"),
                pi("openai/gpt", "openai"),
            ],
            &[],
        );
        assert_eq!(
            row_names(&picker_rows(&models, BaseCodingAgent::Pi, "")),
            [
                "# anthropic",
                "anthropic/opus",
                "anthropic/sonnet",
                "# openai",
                "openai/gpt"
            ]
        );
    }

    #[test]
    fn a_query_searches_every_runtime_by_all_of_its_words() {
        let models = with_catalog(&[pi("openai-codex/gpt-6-sol", "openai-codex")], &[]);
        let rows = picker_rows(&models, BaseCodingAgent::ClaudeCode, "codex sol");
        assert!(rows
            .iter()
            .all(|row| matches!(row, ModelPickerRow::Model(_))));
        let names = row_names(&rows);
        assert!(names.contains(&"gpt-6-sol".to_string()), "{names:?}");
        assert!(names.contains(&"openai-codex/gpt-6-sol".to_string()));
        assert!(!names.contains(&"gpt-6-astra".to_string()));
        assert!(picker_rows(&models, BaseCodingAgent::Pi, "no such model").is_empty());
    }

    #[test]
    fn model_search_matches_label_id_provider_and_runtime() {
        let model = ModelOption {
            executor: BaseCodingAgent::Pi,
            value: "anthropic/claude-sonnet-4".into(),
            label: "Claude Sonnet 4".into(),
            description: Some("Anthropic".into()),
            effort_levels: Vec::new(),
            default_effort: None,
            speed_modes: Vec::new(),
        };
        assert!(model_matches_query(&model, "sonnet"));
        assert!(model_matches_query(&model, "anthropic/"));
        assert!(model_matches_query(&model, "Anthropic"));
        assert!(model_matches_query(&model, "pi sonnet"));
        assert!(!model_matches_query(&model, "codex"));
    }

    #[test]
    fn cli_owned_model_and_effort_policies() {
        for agent in [BaseCodingAgent::Antigravity, BaseCodingAgent::Hermes] {
            assert!(BaseCodingAgent::ALL.contains(&agent));
            let profile = new_profile(agent);
            assert!(reasoning_options(&profile, &[]).is_empty());
            assert!(speed_options(&profile, &[]).is_empty());
            assert_eq!(model_label(&profile, &[]), "Default");
            assert!(static_models().iter().all(|m| m.executor != agent));
        }
        assert_eq!(runtime_label(BaseCodingAgent::Antigravity), "Antigravity");
        assert_eq!(runtime_label(BaseCodingAgent::Hermes), "Hermes");
    }
    #[test]
    fn account_models_keep_runtime_and_raw_fallback() {
        let model = server_contract::model_catalog::AgentModelOption::plain(
            BaseCodingAgent::Antigravity,
            "gemini-4-neon-high".into(),
            "Gemini 4 Neon (High)".into(),
        );
        let models = with_catalog(&[], &[model]);
        let mut profile = new_profile(BaseCodingAgent::Antigravity);
        profile.model = Some("gemini-4-neon-high".into());
        assert_eq!(model_label(&profile, &models), "Gemini 4 Neon (High)");
        assert_eq!(model_label(&profile, &[]), "gemini-4-neon-high");
        assert!(reasoning_options(&profile, &models).is_empty());
    }

    #[test]
    fn only_the_clis_the_cloud_image_carries_run_in_cloud() {
        assert_eq!(
            BaseCodingAgent::ALL
                .into_iter()
                .filter(|executor| runs_in_cloud(*executor))
                .collect::<Vec<_>>(),
            [
                BaseCodingAgent::ClaudeCode,
                BaseCodingAgent::Codex,
                BaseCodingAgent::Pi
            ]
        );
    }

    #[test]
    fn a_session_going_to_cloud_is_offered_only_cloud_agents_and_their_models() {
        assert!(offered(BaseCodingAgent::Hermes, false));
        assert!(!offered(BaseCodingAgent::Hermes, true));
        assert!(!offered(BaseCodingAgent::Antigravity, true));
        assert!(offered(BaseCodingAgent::Codex, true));
        let models = with_catalog(&[], &[]);
        assert!(models
            .iter()
            .filter(|model| offered(model.executor, true))
            .all(|model| runs_in_cloud(model.executor)));
        assert_eq!(
            local_only_agent_label(&new_profile(BaseCodingAgent::Hermes)),
            Some("Hermes")
        );
        assert_eq!(
            local_only_agent_label(&new_profile(BaseCodingAgent::ClaudeCode)),
            None
        );
    }
}
