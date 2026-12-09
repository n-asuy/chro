use backend_protocol::{SkillSource, SkillSummary};
use gpui::prelude::*;
use gpui::{div, px, AnyElement};
use ui_core::i18n::{Locale, TranslationKey as T};

use crate::palette as p;
use crate::services::ComposerSuggestionKind;
use crate::shell::{ComposerPopoverView, SkillsProviderFilter, SkillsScopeFilter};

pub(in crate::shell) fn skill_matches_query(skill: &SkillSummary, query: &str) -> bool {
    query.is_empty()
        || skill.name.to_lowercase().contains(query)
        || skill.description.to_lowercase().contains(query)
        || skill.source_path.to_lowercase().contains(query)
}

pub(in crate::shell) fn split_composer_file_path(path: &str) -> (String, String) {
    let name_start = path.rfind('/').map_or(0, |index| index + 1);
    (
        path[..name_start].to_string(),
        path[name_start..].to_string(),
    )
}

pub(in crate::shell) fn composer_popover_empty_message(
    kind: ComposerSuggestionKind,
    view: ComposerPopoverView,
    loading: bool,
    error: Option<&str>,
    query: &str,
    locale: Locale,
) -> String {
    // The dedicated slash-skill popover exposes its request lifecycle. The
    // original @ popover deliberately keeps file/skill transport failures
    // silent and projects them through the normal empty state.
    if kind == ComposerSuggestionKind::Skill {
        if loading {
            return "Loading skills...".into();
        }
        if let Some(error) = error {
            return error.into();
        }
        return if query.is_empty() {
            "No skills found".into()
        } else {
            "No matching skills".into()
        };
    }

    match view {
        ComposerPopoverView::Files if query.is_empty() => "Type to search files".into(),
        ComposerPopoverView::Sessions => "No sessions found".into(),
        ComposerPopoverView::Skills if query.is_empty() => "No skills found".into(),
        ComposerPopoverView::Skills => "No matching skills".into(),
        _ if query.is_empty() => "Type to search".into(),
        _ => locale.original_text(T::GlobalSearchNoResults).into(),
    }
}

pub(in crate::shell) fn skill_source_label(source: &SkillSource) -> &'static str {
    match source {
        SkillSource::WorkspaceClaude => ".claude",
        SkillSource::WorkspaceAgents => ".agents",
        SkillSource::WorkspaceChro => "workspace",
        SkillSource::UserClaude => "~/.claude",
        SkillSource::UserAgents => "~/.agents",
        SkillSource::UserCodex => "~/.codex",
    }
}

pub(in crate::shell) fn skill_is_workspace(source: &SkillSource) -> bool {
    matches!(
        source,
        SkillSource::WorkspaceClaude | SkillSource::WorkspaceAgents | SkillSource::WorkspaceChro
    )
}

pub(in crate::shell) fn skill_provider(source: &SkillSource) -> SkillsProviderFilter {
    match source {
        SkillSource::WorkspaceClaude | SkillSource::UserClaude => SkillsProviderFilter::Claude,
        SkillSource::UserCodex => SkillsProviderFilter::Codex,
        SkillSource::WorkspaceAgents | SkillSource::WorkspaceChro | SkillSource::UserAgents => {
            SkillsProviderFilter::Agents
        }
    }
}

pub(in crate::shell) fn skill_scope_label(source: &SkillSource, locale: Locale) -> &'static str {
    if skill_is_workspace(source) {
        locale.original_text(T::SettingsTabsWorkspace)
    } else {
        "User"
    }
}

pub(in crate::shell) fn skill_provider_label(source: &SkillSource, locale: Locale) -> &'static str {
    match skill_provider(source) {
        SkillsProviderFilter::Claude => "Claude",
        SkillsProviderFilter::Codex => locale.original_text(T::McpExecutorOptionCodex),
        SkillsProviderFilter::Agents => "Agent Skills",
        SkillsProviderFilter::All => unreachable!("a skill always has a concrete provider"),
    }
}

pub(in crate::shell) fn skill_badge(label: &'static str) -> AnyElement {
    div()
        .px(px(6.0))
        .py(px(2.0))
        .rounded(px(3.0))
        .border_1()
        .border_color(p::card_border())
        .text_size(px(9.0))
        .text_color(p::muted())
        .child(label)
        .into_any_element()
}

pub(in crate::shell) fn skill_matches_panel_filters(
    skill: &SkillSummary,
    scope: SkillsScopeFilter,
    provider: SkillsProviderFilter,
    query: &str,
) -> bool {
    if matches!(scope, SkillsScopeFilter::Workspace) && !skill_is_workspace(&skill.source) {
        return false;
    }
    if matches!(scope, SkillsScopeFilter::User) && skill_is_workspace(&skill.source) {
        return false;
    }
    if provider != SkillsProviderFilter::All && skill_provider(&skill.source) != provider {
        return false;
    }
    query.is_empty()
        || skill.name.to_lowercase().contains(query)
        || skill.description.to_lowercase().contains(query)
        || skill.source_path.to_lowercase().contains(query)
}

pub(in crate::shell) fn skill_tree_path(
    abs_dir: &str,
    workspace_path: Option<&str>,
) -> Option<String> {
    let root = workspace_path?
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string();
    let absolute = abs_dir.replace('\\', "/").trim_end_matches('/').to_string();
    if absolute == root {
        return Some("/".into());
    }
    let prefix = format!("{root}/");
    absolute
        .strip_prefix(&prefix)
        .map(|relative| format!("/{}", relative.trim_start_matches('/')))
}

pub(in crate::shell) fn tree_path_contains_hidden(path: &str) -> bool {
    path.split('/').any(|segment| segment.starts_with('.'))
}
