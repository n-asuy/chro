//! Settings surfaces and diagnostics rendering.

mod agent_store;
mod agents;
mod background;
mod local_runtime;
pub(in crate::shell) mod plugins;
mod resident;
mod run_location;
pub(in crate::shell) use resident::{
    app_version, backend_button, checkbox_mark, resident_control, ControlStyle, QuitConfirm,
    ResidentBackendUi, ResidentDialog, DIALOG_WIDTH,
};
mod default_profile;
mod domain_state;
pub(in crate::shell) use agent_store::{AgentChanges, AgentStore};
pub(in crate::shell) use agents::AgentLaunchPanel;
mod mobile;
mod screen_share;
mod skills;
mod store;
pub(in crate::shell) use store::{SettingsChanges, SettingsStore};

pub(in crate::shell) use domain_state::*;
pub(super) use skills::*;

use super::*;
use crate::settings_view::{
    settings_page_header, SETTINGS_BUTTON_HEIGHT, SETTINGS_CARD_RADIUS, SETTINGS_CONTROL_HEIGHT,
    SETTINGS_CONTROL_TEXT_SIZE, SETTINGS_DESCRIPTION_LINE_HEIGHT, SETTINGS_DESCRIPTION_SIZE,
    SETTINGS_MENU_TOP, SETTINGS_META_LINE_HEIGHT, SETTINGS_META_SIZE, SETTINGS_ROW_PADDING_X,
    SETTINGS_ROW_PADDING_Y, SETTINGS_ROW_TITLE_LINE_HEIGHT, SETTINGS_ROW_TITLE_SIZE,
    SETTINGS_SECTION_GAP, SETTINGS_SECTION_TITLE_LINE_HEIGHT, SETTINGS_SECTION_TITLE_SIZE,
};

const WORKTREE_ROW_HEIGHT: f32 = 52.0;

fn worktree_list_height(rows: usize) -> f32 {
    rows.min(9) as f32 * WORKTREE_ROW_HEIGHT
}

fn worktree_listing(panel: &WorktreeDiagnosticsPanelState) -> (Vec<usize>, Vec<(&str, usize)>) {
    let mut indices = Vec::new();
    let mut counts = std::collections::HashMap::new();
    for (index, entry) in panel.entries().iter().enumerate() {
        if panel.shows(entry) {
            indices.push(index);
        }
        if let Some(project) = entry.project.as_deref() {
            *counts.entry(project).or_insert(0) += 1;
        }
    }
    let mut projects: Vec<_> = counts.into_iter().collect();
    projects.sort_unstable();
    if let Some(&(project, count)) = projects.first() {
        debug_assert_eq!(panel.project_entry_count(project), count);
    }
    (indices, projects)
}

#[cfg(test)]
fn large_worktree_panel() -> WorktreeDiagnosticsPanelState {
    let entries = (0..750)
        .map(|i| backend_protocol::WorktreeEntryInfo {
            path: format!("/wt/{i}"),
            name: i.to_string(),
            modified_at: None,
            project: Some(format!("p{:02}", i % 12)),
            activity: if i % 24 < 12 {
                backend_protocol::WorktreeActivity::Active
            } else {
                backend_protocol::WorktreeActivity::Finished
            },
        })
        .collect();
    WorktreeDiagnosticsPanelState {
        load: WorktreeDiagnosticsLoadState::Ready(crate::services::WorktreeDiagnosticsPayload {
            info: backend_protocol::WorktreeInfoResponse {
                base_dir: "/wt".into(),
                entries,
            },
            sizes: crate::services::WorktreeSizesState::Loading,
        }),
        ..Default::default()
    }
}

#[cfg(test)]
#[gpui::test]
fn only_visible_worktrees_publish_toggle_and_delete_bounds(cx: &mut gpui::TestAppContext) {
    let clock = std::rc::Rc::new(crate::shell::host::ManualClock::new());
    let (shell, mut window) = crate::shell::test_host::open_window(clock, Default::default(), cx);
    window.update(|_, cx| {
        shell.update(cx, |shell, cx| {
            shell.settings_state.settings_modal_open = true;
            shell.settings_state.settings_section =
                crate::settings_view::SettingsSection::Developer;
            shell.settings_state.worktree_diagnostics_panel = large_worktree_panel();
            cx.notify();
        });
    });
    window.run_until_parked();
    window.update(|_, cx| {
        let bounds = shell.read(cx).painted_accessibility.laid_out_bounds();
        for action in ["toggle", "delete"] {
            let prefix = format!("settings.worktree.{action}:");
            let count = bounds.keys().filter(|key| key.starts_with(&prefix)).count();
            assert_eq!(count, 9, "{action}");
            for i in 0..9 {
                let rect = bounds[&format!("{prefix}/wt/{i}")];
                assert!(rect.width > 0.0 && rect.height > 0.0);
            }
        }
    });
}

#[test]
fn worktree_viewport_caps_height_and_keeps_global_chip_counts() {
    assert_eq!(worktree_list_height(2), 104.0);
    assert_eq!(worktree_list_height(2000), 468.0);
    let panel = WorktreeDiagnosticsPanelState {
        project_filter: Some("p11".into()),
        finished_only: true,
        ..large_worktree_panel()
    };
    let (indices, projects) = worktree_listing(&panel);
    assert_eq!(projects.len(), 12);
    assert_eq!(projects[11], ("p11", 62));
    assert_eq!(indices, (23..750).step_by(24).collect::<Vec<_>>());
}

fn settings_section(heading: &'static str, description: Option<&'static str>) -> gpui::Div {
    div().w_full().flex().flex_col().gap(px(8.0)).child(
        div()
            .px(px(2.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .text_size(px(SETTINGS_SECTION_TITLE_SIZE))
                    .line_height(px(SETTINGS_SECTION_TITLE_LINE_HEIGHT))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(p::text())
                    .child(heading),
            )
            .when_some(description, |header, description| {
                header.child(
                    div()
                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                        .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                        .text_color(p::muted())
                        .child(description),
                )
            }),
    )
}

pub(super) fn settings_card() -> gpui::Div {
    div()
        .rounded(px(SETTINGS_CARD_RADIUS))
        .border_1()
        .border_color(p::card_border_alpha(0.35))
        .bg(p::card_bg())
}

pub(super) fn settings_row(title: &'static str, description: Option<&'static str>) -> gpui::Div {
    div()
        .px(px(SETTINGS_ROW_PADDING_X))
        .py(px(SETTINGS_ROW_PADDING_Y))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(20.0))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                        .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p::text())
                        .child(title),
                )
                .when_some(description, |label, description| {
                    label.child(
                        div()
                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                            .text_color(p::muted())
                            .child(description),
                    )
                }),
        )
}

fn settings_agent_select_menu(
    id: &'static str,
    heading: &'static str,
    rows: Vec<AnyElement>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .absolute()
        .right(px(SETTINGS_ROW_PADDING_X))
        .top(px(SETTINGS_MENU_TOP))
        .w(px(212.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .p(px(4.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(p::card_border_alpha(0.5))
        .bg(p::card_bg())
        .shadow_lg()
        .on_click(|_event, _window, cx| cx.stop_propagation())
        .child(
            div()
                .px(px(8.0))
                .py(px(4.0))
                .text_size(px(SETTINGS_META_SIZE))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(p::muted())
                .child(heading),
        )
        .child(div().mx(px(4.0)).h(px(1.0)).bg(p::card_border_alpha(0.6)))
        .child(
            div()
                .id((id, 1_usize))
                .max_h(px(320.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .children(rows),
        )
}

fn settings_agent_select_row(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    selected: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    div()
        .id(id)
        .focusable()
        .tab_stop(true)
        .focus_visible(p::focus_ring_style)
        .h(px(28.0))
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .px(px(8.0))
        .rounded(px(5.0))
        .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
        .text_color(p::text())
        .cursor_pointer()
        .hover(|style| style.bg(p::hover()))
        .active(|style| style.bg(p::pressed()))
        .on_click(on_click)
        .child(div().min_w_0().flex_1().truncate().child(label))
        .when(selected, |row| row.child(icon("check", 13.0, p::text())))
        .into_any_element()
}

impl ChroShell {
    pub(super) fn skills_scope_filter_button(
        &self,
        filter: SkillsScopeFilter,
        label: &'static str,
        count: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.skills_panel.scope == filter;
        div()
            .id(SharedString::from(format!("skills-scope-{filter:?}")))
            .h(px(26.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(5.0))
            .rounded(px(3.0))
            .text_size(px(11.0))
            .text_color(if selected { p::text() } else { p::muted() })
            .when(selected, |button| button.bg(p::hover()))
            .cursor_pointer()
            .hover(|style| style.text_color(p::text()))
            .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                shell.set_skills_scope_filter(filter, cx)
            }))
            .child(label)
            .when_some(count, |button, count| {
                button.child(
                    div()
                        .text_size(px(9.5))
                        .text_color(p::chevron())
                        .child(count.to_string()),
                )
            })
            .into_any_element()
    }

    pub(super) fn worktree_project_filter_button(
        &self,
        id: SharedString,
        project: Option<String>,
        label: SharedString,
        count: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self
            .settings_state
            .worktree_diagnostics_panel
            .project_filter
            == project;
        let control = format!(
            "settings.worktrees.project:{}",
            project.as_deref().unwrap_or_default()
        );
        let button = div()
            .flex_none()
            .id(id)
            .focusable()
            .tab_stop(true)
            .focus_visible(p::focus_ring_style)
            .h(px(26.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(5.0))
            .rounded(px(3.0))
            .text_size(px(11.0))
            .text_color(if selected { p::text() } else { p::muted() })
            .when(selected, |button| button.bg(p::hover()))
            .cursor_pointer()
            .hover(|style| style.text_color(p::text()))
            .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                shell.set_worktree_project_filter(project.clone(), cx)
            }))
            .child(label)
            .when_some(count, |button, count| {
                button.child(
                    div()
                        .text_size(px(SETTINGS_META_SIZE))
                        .text_color(p::chevron())
                        .child(count.to_string()),
                )
            });
        self.laid_out_for(vec![control], button)
    }

    pub(super) fn skills_provider_filter_button(
        &self,
        filter: SkillsProviderFilter,
        label: &'static str,
        count: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.skills_panel.provider == filter;
        div()
            .id(SharedString::from(format!("skills-provider-{filter:?}")))
            .h(px(26.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(5.0))
            .rounded(px(3.0))
            .text_size(px(11.0))
            .text_color(if selected { p::text() } else { p::muted() })
            .when(selected, |button| button.bg(p::hover()))
            .cursor_pointer()
            .hover(|style| style.text_color(p::text()))
            .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                shell.set_skills_provider_filter(filter, cx)
            }))
            .child(label)
            .when_some(count, |button, count| {
                button.child(
                    div()
                        .text_size(px(9.5))
                        .text_color(p::chevron())
                        .child(count.to_string()),
                )
            })
            .into_any_element()
    }

    pub(super) fn skill_card(
        &self,
        skill: &SkillSummary,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let skill_for_select = skill.clone();
        let skill_for_folder = skill.clone();
        div()
            .id(("skill-card", index))
            .group("skill-card")
            .relative()
            .flex_basis(px(240.0))
            .flex_grow_1()
            .min_w(px(220.0))
            .min_h(px(132.0))
            .flex()
            .flex_col()
            .gap(px(9.0))
            .p(px(12.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .cursor_pointer()
            .hover(|style| style.bg(p::hover()).border_color(p::muted()))
            .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                shell.select_skill(skill_for_select.clone(), cx)
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .pr(px(24.0))
                    .child(icon("book-open", 15.0, p::muted()))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .tooltip_text(
                                cx,
                                self.text_with(
                                    T::SkillsSourceAction,
                                    &[("path", &skill.source_path)],
                                ),
                                ui_core::MOTION.tooltip_delay,
                            )
                            .text_size(px(13.0))
                            .text_color(p::text())
                            .child(skill.name.clone()),
                    ),
            )
            .child(
                div()
                    .min_h(px(42.0))
                    .line_clamp(3)
                    .tooltip_text(
                        cx,
                        self.text_with(T::SkillsSourceAction, &[("path", &skill.source_path)]),
                        ui_core::MOTION.tooltip_delay,
                    )
                    .text_ellipsis()
                    .overflow_hidden()
                    .text_size(px(11.0))
                    .line_height(relative(1.55))
                    .text_color(if skill.description.is_empty() {
                        p::chevron()
                    } else {
                        p::muted()
                    })
                    .when(skill.description.is_empty(), |text| text.italic())
                    .child(if skill.description.is_empty() {
                        self.text(T::SkillsNoDescription).into()
                    } else {
                        skill.description.clone()
                    }),
            )
            .child(
                div()
                    .mt_auto()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(skill_badge(skill_scope_label(&skill.source, self.locale())))
                    .child(skill_badge(skill_provider_label(
                        &skill.source,
                        self.locale(),
                    ))),
            )
            .child(
                div()
                    .id(("skill-open-folder", index))
                    .focusable()
                    .tab_stop(true)
                    .tooltip_text(
                        cx,
                        self.text(T::SkillsOpenFolder),
                        ui_core::MOTION.tooltip_delay,
                    )
                    .opacity(0.0)
                    .group_hover("skill-card", |style| style.opacity(0.7))
                    .absolute()
                    .right(px(7.0))
                    .top(px(7.0))
                    .size(px(25.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .text_color(p::muted())
                    .hover(|style| style.opacity(1.0).bg(p::pressed()).text_color(p::text()))
                    .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                        cx.stop_propagation();
                        shell.open_skill_folder(&skill_for_folder, cx);
                    }))
                    .child(icon("folder", 14.0, p::muted())),
            )
            .into_any_element()
    }

    pub(super) fn skills_panel_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let query = self
            .skills_search_input
            .read(cx)
            .content()
            .trim()
            .to_lowercase();
        let skills = match &self.skills_panel.load {
            SkillsPanelLoadState::Ready(skills) => skills.as_slice(),
            SkillsPanelLoadState::NotLoaded
            | SkillsPanelLoadState::Loading
            | SkillsPanelLoadState::Failed(_) => &[],
        };
        let workspace_count = skills
            .iter()
            .filter(|skill| skill_is_workspace(&skill.source))
            .count();
        let claude_count = skills
            .iter()
            .filter(|skill| skill_provider(&skill.source) == SkillsProviderFilter::Claude)
            .count();
        let codex_count = skills
            .iter()
            .filter(|skill| skill_provider(&skill.source) == SkillsProviderFilter::Codex)
            .count();
        let agents_count = skills.len() - claude_count - codex_count;
        let visible = skills
            .iter()
            .filter(|skill| {
                skill_matches_panel_filters(
                    skill,
                    self.skills_panel.scope,
                    self.skills_panel.provider,
                    &query,
                )
            })
            .collect::<Vec<_>>();
        let scope_filters = div()
            .flex()
            .items_center()
            .gap(px(2.0))
            .p(px(2.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(p::card_border())
            .child(self.skills_scope_filter_button(SkillsScopeFilter::All, "All", None, cx))
            .child(self.skills_scope_filter_button(
                SkillsScopeFilter::Workspace,
                self.text(T::SettingsTabsWorkspace),
                Some(workspace_count),
                cx,
            ))
            .child(self.skills_scope_filter_button(
                SkillsScopeFilter::User,
                "User",
                Some(skills.len() - workspace_count),
                cx,
            ));
        let mut provider_filters = div()
            .flex()
            .items_center()
            .gap(px(2.0))
            .p(px(2.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(p::card_border())
            .child(self.skills_provider_filter_button(SkillsProviderFilter::All, "All", None, cx));
        if claude_count > 0 {
            provider_filters = provider_filters.child(self.skills_provider_filter_button(
                SkillsProviderFilter::Claude,
                "Claude",
                Some(claude_count),
                cx,
            ));
        }
        if codex_count > 0 {
            provider_filters = provider_filters.child(self.skills_provider_filter_button(
                SkillsProviderFilter::Codex,
                self.text(T::McpExecutorOptionCodex),
                Some(codex_count),
                cx,
            ));
        }
        if agents_count > 0 {
            provider_filters = provider_filters.child(self.skills_provider_filter_button(
                SkillsProviderFilter::Agents,
                "Agent Skills",
                Some(agents_count),
                cx,
            ));
        }

        let body = match &self.skills_panel.load {
            SkillsPanelLoadState::NotLoaded | SkillsPanelLoadState::Loading => div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(12.0))
                .text_color(p::muted())
                .child(crate::icons::spinner(16.0, p::muted()))
                .child(self.text(T::SkillsLoading))
                .into_any_element(),
            SkillsPanelLoadState::Failed(error) => div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(9.0))
                .text_center()
                .text_size(px(12.0))
                .text_color(p::muted())
                .child(icon("book-open", 27.0, p::chevron()))
                .child(self.text(T::SkillsLoadError))
                .child(
                    div()
                        .max_w(px(420.0))
                        .text_size(px(10.5))
                        .text_color(p::error_text())
                        .child(error.clone()),
                )
                .child(
                    div()
                        .id("skills-retry")
                        .px(px(10.0))
                        .h(px(28.0))
                        .flex()
                        .items_center()
                        .rounded(px(5.0))
                        .border_1()
                        .border_color(p::card_border())
                        .cursor_pointer()
                        .hover(|style| style.bg(p::hover()).text_color(p::text()))
                        .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                            shell.ensure_skills_panel_loaded(true, cx);
                            cx.notify();
                        }))
                        .child(self.text(T::GalleryRetry)),
                )
                .into_any_element(),
            SkillsPanelLoadState::Ready(_) if visible.is_empty() => div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .text_center()
                .text_color(p::muted())
                .child(icon("book-open", 27.0, p::chevron()))
                .child(div().text_size(px(12.0)).child(if skills.is_empty() {
                    "No skills found"
                } else {
                    "No matching skills"
                }))
                .child(
                    div()
                        .max_w(px(330.0))
                        .text_size(px(10.5))
                        .line_height(relative(1.55))
                        .text_color(p::chevron())
                        .child(self.text(T::SkillsSearchLocations)),
                )
                .into_any_element(),
            SkillsPanelLoadState::Ready(_) => div()
                .flex()
                .flex_wrap()
                .items_start()
                .gap(px(12.0))
                .children(
                    visible
                        .iter()
                        .enumerate()
                        .map(|(index, skill)| self.skill_card(skill, index, cx)),
                )
                .into_any_element(),
        };

        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(p::card_bg())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(20.0))
                    .py(px(12.0))
                    .border_b_1()
                    .border_color(p::card_border())
                    .child(
                        input_chrome(&self.skills_search_input, cx)
                            .min_w(px(180.0))
                            .flex_1()
                            .h(px(32.0))
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .px(px(9.0))
                            .rounded(px(5.0))
                            .border_1()
                            .border_color(p::card_border())
                            .child(icon("search", 14.0, p::muted()))
                            .child(self.skills_search_input.clone()),
                    )
                    .child(scope_filters)
                    .child(provider_filters),
            )
            .child(
                div()
                    .id("skills-panel-scroll")
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .p(px(20.0))
                    .child(body),
            )
            .into_any_element()
    }

    pub(super) fn gallery_row(
        &self,
        scope: backend_protocol::WorkspaceScope,
        items: Vec<backend_protocol::MediaItem>,
        row_index: usize,
        layout: GalleryGridLayout,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .h(px(layout.row_height))
            .w_full()
            .flex()
            .items_start()
            .gap(px(12.0))
            .children(items.into_iter().enumerate().map(|(column, item)| {
                let relative_path = item.relative_path.clone();
                let open_path = relative_path.clone();
                let keyboard_open_path = relative_path.clone();
                let name = relative_path
                    .rsplit('/')
                    .next()
                    .filter(|name| !name.is_empty())
                    .unwrap_or(&relative_path)
                    .to_string();
                let binary_path = crate::services::backend::resource_path(|origin| {
                    backend_protocol::client::scoped_binary_file_url(
                        origin,
                        gallery_git_scope(scope),
                        &relative_path,
                    )
                });
                let video_thumbnail = self
                    .gallery_video_thumbnails
                    .get(&(scope, relative_path.clone()))
                    .and_then(|state| match state {
                        GalleryVideoThumbnailState::Ready(image) => Some(image.clone()),
                        GalleryVideoThumbnailState::Loading
                        | GalleryVideoThumbnailState::Failed => None,
                    });
                let focus_handle = self
                    .gallery_tile_focus_handles
                    .borrow_mut()
                    .entry((scope, relative_path.clone()))
                    .or_insert_with(|| cx.focus_handle().tab_stop(true))
                    .clone();
                let group = SharedString::from(format!("gallery-tile-{scope:?}-{relative_path}"));
                div()
                    .id(("gallery-tile", row_index * layout.columns + column))
                    .tooltip_text(cx, relative_path.clone(), ui_core::MOTION.tooltip_delay)
                    .group(group.clone())
                    .relative()
                    .size(px(layout.tile_size))
                    .flex_none()
                    .overflow_hidden()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::hover())
                    .cursor_pointer()
                    .hover(|style| style.border_color(p::muted()))
                    .track_focus(&focus_handle)
                    .focus_visible(p::focus_ring_style)
                    .on_key_down(cx.surface_listener(
                        move |shell, event: &KeyDownEvent, window, cx| {
                            let key = event.keystroke.key.to_ascii_lowercase();
                            if matches!(key.as_str(), "enter" | "space") {
                                window.prevent_default();
                                cx.stop_propagation();
                                shell.open_gallery_item(scope, keyboard_open_path.clone(), cx);
                            }
                        },
                    ))
                    .on_click(
                        cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                            if event.standard_click() {
                                shell.open_gallery_item(scope, open_path.clone(), cx);
                            }
                        }),
                    )
                    .when(item.kind == "video", |tile| {
                        tile.when_some(video_thumbnail, |tile, image| {
                            tile.child(
                                crate::user_images::user_img(image)
                                    .size_full()
                                    .object_fit(ObjectFit::Cover),
                            )
                        })
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .size(px(36.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded_full()
                                        .bg(p::alpha(0x000000, 0.45))
                                        .text_size(px(16.0))
                                        .text_color(gpui::white())
                                        .child("▶"),
                                ),
                        )
                    })
                    .when(item.kind != "video", |tile| {
                        tile.when_some(binary_path, |tile, path| {
                            tile.child(
                                crate::user_images::backend_img(path)
                                    .size_full()
                                    .object_fit(ObjectFit::Cover),
                            )
                        })
                    })
                    .child(
                        div()
                            .id("gallery-filename")
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .px(px(8.0))
                            .py(px(6.0))
                            .truncate()
                            .bg(p::alpha(0x000000, 0.55))
                            .text_size(px(10.5))
                            .text_color(gpui::white())
                            .opacity(0.0)
                            .group_hover(group, |style| style.opacity(1.0))
                            .child(name),
                    )
            }))
            .into_any_element()
    }

    pub(super) fn gallery_content(
        &self,
        task_run_id: Option<backend_protocol::RunId>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(scope) = self.gallery_scope(task_run_id) else {
            return self.resource_empty_state(
                self.text(T::WorktreeGalleryTab),
                "No workspace selected",
                "Open a project to scan its renderable images and videos.",
            );
        };
        let state = self.galleries.get(&scope);
        let loading = state.is_none_or(|state| matches!(state.load, GalleryLoadState::Loading));
        let envelope = state.and_then(|state| match &state.load {
            GalleryLoadState::Ready(envelope) => Some(envelope),
            GalleryLoadState::Loading | GalleryLoadState::Failed(_) => None,
        });
        let count = envelope.map_or(0, |envelope| envelope.items.len());
        let truncated = envelope.is_some_and(|envelope| envelope.truncated);
        let retry_focus = self.gallery_focus_handle(scope, "\0retry", cx);
        let refresh_focus = self.gallery_focus_handle(scope, "\0refresh", cx);
        let body = match state.map(|state| &state.load) {
            None | Some(GalleryLoadState::Loading) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(crate::icons::spinner(24.0, p::muted()))
                .into_any_element(),
            Some(GalleryLoadState::Failed(error)) => div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .text_size(px(12.0))
                .text_color(p::muted())
                .child(icon("image", 25.0, p::chevron()))
                .child(self.text(T::GalleryLoadError))
                .child(
                    div()
                        .max_w(px(420.0))
                        .text_size(px(10.5))
                        .text_color(p::error_text())
                        .child(error.clone()),
                )
                .child(
                    div()
                        .id("gallery-retry")
                        .h(px(28.0))
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .rounded(px(5.0))
                        .border_1()
                        .border_color(p::card_border())
                        .cursor_pointer()
                        .track_focus(&retry_focus)
                        .focus_visible(|style| p::focus_ring_style(style).border_color(p::blue()))
                        .hover(|style| style.bg(p::hover()).text_color(p::text()))
                        .on_key_down(cx.surface_listener(
                            move |shell, event: &KeyDownEvent, window, cx| {
                                let key = event.keystroke.key.to_ascii_lowercase();
                                if matches!(key.as_str(), "enter" | "space") {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                    shell.refresh_gallery(scope, cx);
                                }
                            },
                        ))
                        .on_click(cx.surface_listener(
                            move |shell, event: &ClickEvent, _window, cx| {
                                if event.standard_click() {
                                    shell.refresh_gallery(scope, cx);
                                }
                            },
                        ))
                        .child(self.text(T::GalleryRetry)),
                )
                .into_any_element(),
            Some(GalleryLoadState::Ready(envelope)) if envelope.items.is_empty() => div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(9.0))
                .text_size(px(12.0))
                .text_color(p::muted())
                .child(icon("image", 25.0, p::chevron()))
                .child(self.text(T::GalleryEmpty))
                .into_any_element(),
            Some(GalleryLoadState::Ready(envelope)) => {
                let layout = self
                    .gallery_grid_layouts
                    .get(&scope)
                    .copied()
                    .unwrap_or_else(|| gallery_grid_layout(0.0));
                let items = Arc::new(envelope.items.clone());
                let row_count = items.len().div_ceil(layout.columns);
                let list_state = self.gallery_list_state(scope, row_count, layout.row_height);
                let shell = cx.weak_entity();
                list(list_state, move |row_index, _window, cx| {
                    let start = row_index * layout.columns;
                    let row = items[start..(start + layout.columns).min(items.len())].to_vec();
                    shell
                        .update(cx, |shell, cx| {
                            shell.gallery_row(scope, row, row_index, layout, cx)
                        })
                        .unwrap_or_else(|_| div().into_any_element())
                })
                .size_full()
                .into_any_element()
            }
        };
        let measure_shell = cx.weak_entity();
        let measurement = canvas(
            move |bounds, _window, cx| {
                let width = f32::from(bounds.size.width);
                let shell = measure_shell.clone();
                cx.defer(move |cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        shell.record_gallery_grid_width(scope, width, cx);
                    });
                });
            },
            |_bounds, _measurement, _window, _cx| {},
        )
        .absolute()
        .inset_0();
        let refresh_icon = if loading {
            crate::motion::ambient::svg(
                SharedString::from(format!("gallery-refresh-spin-{scope:?}")),
                icon("refresh-cw", 15.0, p::muted()),
                Duration::from_secs(1),
                |icon, progress| {
                    icon.with_transformation(Transformation::rotate(gpui::percentage(progress)))
                },
            )
        } else {
            icon("refresh-cw", 15.0, p::muted()).into_any_element()
        };

        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(p::card_bg())
            .child(
                div()
                    .h(px(44.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(16.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .text_size(px(11.0))
                            .text_color(p::muted())
                            .when(count > 0, |counter| {
                                counter
                                    .child(icon("image", 15.0, p::muted()))
                                    .child(format!("{count}{}", if truncated { "+" } else { "" }))
                            }),
                    )
                    .child(
                        div()
                            .id("gallery-refresh")
                            .tooltip_text(
                                cx,
                                self.text(T::GalleryRefresh),
                                ui_core::MOTION.tooltip_delay,
                            )
                            .size(px(28.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .track_focus(&refresh_focus)
                            .focus_visible(|style| {
                                p::focus_ring_style(style)
                                    .bg(p::hover())
                                    .text_color(p::text())
                            })
                            .hover(|style| style.bg(p::hover()).text_color(p::text()))
                            .on_key_down(cx.surface_listener(
                                move |shell, event: &KeyDownEvent, window, cx| {
                                    let key = event.keystroke.key.to_ascii_lowercase();
                                    if matches!(key.as_str(), "enter" | "space") {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                        shell.refresh_gallery(scope, cx);
                                    }
                                },
                            ))
                            .on_click(cx.surface_listener(
                                move |shell, event: &ClickEvent, _window, cx| {
                                    if event.standard_click() {
                                        shell.refresh_gallery(scope, cx);
                                    }
                                },
                            ))
                            .child(refresh_icon),
                    ),
            )
            .when(truncated, |panel| {
                panel.child(
                    div()
                        .flex_none()
                        .px(px(16.0))
                        .pb(px(8.0))
                        .text_size(px(10.5))
                        .text_color(p::muted())
                        .child(self.text_with(T::GalleryTruncated, &[("limit", "2000")])),
                )
            })
            .child(
                div().min_h_0().flex_1().px(px(16.0)).pb(px(16.0)).child(
                    div()
                        .relative()
                        .size_full()
                        .min_h_0()
                        .child(body)
                        .child(measurement),
                ),
            )
            .into_any_element()
    }

    pub(super) fn mcp_settings_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let (config_path, is_toml, _servers_count, loading, load_error) =
            match &self.settings_state.mcp_panel.load {
                McpConfigLoadState::NotLoaded => (None, false, 0, false, None),
                McpConfigLoadState::Loading => (None, false, 0, true, None),
                McpConfigLoadState::Ready(response) => (
                    Some(response.config_path.clone()),
                    response.mcp_config.is_toml_config,
                    response.servers_count,
                    false,
                    None,
                ),
                McpConfigLoadState::Failed(error) => (None, false, 0, false, Some(error.clone())),
            };
        let save_disabled = loading
            || !self.settings_state.mcp_panel.dirty
            || self.settings_state.mcp_panel.validation_error.is_some()
            || matches!(self.settings_state.mcp_panel.save, McpSaveState::Saving);
        let status_supported = !matches!(self.settings_state.mcp_panel.target, BaseCodingAgent::Pi);
        let mcp_agent_label = self.executor_option_label(self.settings_state.mcp_panel.target);
        let target_menu_open = self.settings_state.settings_menu_open
            == Some(crate::settings_view::SettingsMenu::McpTarget);
        let status_loading = matches!(
            self.settings_state.mcp_panel.connection,
            McpConnectionState::Loading
        );
        let status_body =
            match &self.settings_state.mcp_panel.connection {
                McpConnectionState::NotChecked | McpConnectionState::Loading => None,
                McpConnectionState::Ready { result, checked_at } => Some(
                    div()
                        .flex()
                        .flex_col()
                        .children(result.servers.iter().map(|server| {
                            div()
                                .min_h(px(46.0))
                                .px(px(SETTINGS_ROW_PADDING_X))
                                .py(px(10.0))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(12.0))
                                .border_b_1()
                                .border_color(p::card_border_alpha(0.3))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap(px(1.0))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                                                .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(p::text())
                                                .child(server.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .font_family(p::MONO_FONT)
                                                .text_size(px(SETTINGS_META_SIZE))
                                                .line_height(px(SETTINGS_META_LINE_HEIGHT))
                                                .text_color(p::muted())
                                                .child(server.command.clone()),
                                        ),
                                )
                                .child(
                                    Badge::new(if server.connected {
                                        self.text(T::McpStatusConnected)
                                    } else {
                                        self.text(T::McpStatusDisconnected)
                                    })
                                    .color(
                                        if server.connected {
                                            BadgeColor::Green
                                        } else {
                                            BadgeColor::Neutral
                                        },
                                    ),
                                )
                        }))
                        .when(result.servers.is_empty(), |body| {
                            body.child(
                                div()
                                    .px(px(SETTINGS_ROW_PADDING_X))
                                    .py(px(SETTINGS_ROW_PADDING_Y))
                                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                    .text_color(p::muted())
                                    .child(self.text(T::McpStatusNoServers)),
                            )
                        })
                        .child(
                            div()
                                .px(px(SETTINGS_ROW_PADDING_X))
                                .py(px(8.0))
                                .text_size(px(SETTINGS_META_SIZE))
                                .line_height(px(SETTINGS_META_LINE_HEIGHT))
                                .text_color(p::muted())
                                .child(self.text_with(
                                    T::McpStatusLastChecked,
                                    &[("timestamp", checked_at)],
                                )),
                        )
                        .into_any_element(),
                ),
                McpConnectionState::Failed { error, checked_at } => Some(
                    div()
                        .px(px(SETTINGS_ROW_PADDING_X))
                        .py(px(12.0))
                        .child(
                            div()
                                .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                .text_color(p::error_text())
                                .child(format!("{}: {error}", self.text(T::McpStatusError))),
                        )
                        .child(
                            div()
                                .mt(px(4.0))
                                .text_size(px(SETTINGS_META_SIZE))
                                .line_height(px(SETTINGS_META_LINE_HEIGHT))
                                .text_color(p::muted())
                                .child(self.text_with(
                                    T::McpStatusLastChecked,
                                    &[("timestamp", checked_at)],
                                )),
                        )
                        .into_any_element(),
                ),
            };
        let save_label = match self.settings_state.mcp_panel.save {
            McpSaveState::Idle => self.text(T::SaveButton),
            McpSaveState::Saving => self.text(T::SavingButton),
            McpSaveState::Saved => self.text(T::SavedButton),
            McpSaveState::Failed(_) => self.text(T::SaveButton),
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(SETTINGS_SECTION_GAP))
            .child(settings_page_header(
                self.text(T::SettingsTabsMcp),
                Some(self.text(T::McpJsonCardDescription).into()),
            ))
            .child(
                settings_section(self.text(T::McpTargetAgentLabel), None).child(
                    settings_card()
                        .relative()
                        .px(px(SETTINGS_ROW_PADDING_X))
                        .py(px(SETTINGS_ROW_PADDING_Y))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(20.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                                        .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child(self.text(T::McpTargetAgentLabel)),
                                )
                                .child(
                                    div()
                                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                        .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                        .text_color(p::muted())
                                        .child(self.text(T::McpTargetAgentDescription)),
                                ),
                        )
                        .child(
                            self.laid_out_for(vec!["settings.mcp.target-menu".into()], div()
                                .id("mcp-target-select")
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(p::focus_ring_style)
                                .w(px(172.0))
                                .h(px(SETTINGS_CONTROL_HEIGHT))
                                .flex()
                                .items_center()
                                .justify_between()
                                .px(px(10.0))
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(p::card_border())
                                .bg(p::canvas())
                                .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
                                .cursor_pointer()
                                .hover(|style| style.bg(p::hover()))
                                .on_click(cx.surface_listener(
                                    |shell, event: &ClickEvent, _window, cx| {
                                        if event.standard_click() {
                                            cx.stop_propagation();
                                            shell.toggle_settings_menu(
                                                crate::settings_view::SettingsMenu::McpTarget,
                                                cx,
                                            );
                                        }
                                    },
                                ))
                                .child(mcp_agent_label)
                                .child(icon(
                                    if target_menu_open {
                                        "chevron-up"
                                    } else {
                                        "chevron-down"
                                    },
                                    13.0,
                                    p::muted(),
                                ))),
                        )
                        .children(self.surfaces.render(
                            "settings-mcp-target",
                            (target_menu_open).then_some(()),
                            POPUP_DURATION,
                            |()| {
                                gpui::deferred(
                                    settings_agent_select_menu(
                                        "mcp-target-menu",
                                        self.text(T::McpTargetAgentLabel),
                                        MCP_TARGET_EXECUTORS
                                            .into_iter()
                                            .map(|executor| {
                                                self.laid_out_for(vec![format!("settings.mcp.target:{}", executor.cli_name())], settings_agent_select_row(
                                                    format!(
                                                        "mcp-target-{}",
                                                        executor.cli_name()
                                                    ),
                                                    self.executor_option_label(executor),
                                                    self.settings_state.mcp_panel.target
                                                        == executor,
                                                    cx.surface_listener(
                                                        move |shell, _event, _window, cx| {
                                                            shell
                                                                .select_mcp_target(executor, cx)
                                                        },
                                                    ),
                                                ))
                                            })
                                            .collect(),
                                    )
                                    .popup_motion(PopupSide::Bottom),
                                )
                                .with_priority(50)
                                .into_any_element()
                            },
                        )),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .px(px(2.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(SETTINGS_SECTION_TITLE_SIZE))
                                    .line_height(px(SETTINGS_SECTION_TITLE_LINE_HEIGHT))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(p::text())
                                    .child(self.text(T::McpStatusCardTitle)),
                            )
                            .child(
                                self.laid_out_for(vec!["settings.mcp.check".into()], div()
                                    .id("mcp-check-status")
                                    .focusable()
                                    .tab_stop(true)
                                    .focus_visible(p::focus_ring_style)
                                    .h(px(SETTINGS_BUTTON_HEIGHT))
                                    .px(px(10.0))
                                    .flex()
                                    .items_center()
                                    .rounded(px(6.0))
                                    .border_1()
                                    .border_color(p::card_border())
                                    .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .when(status_loading || !status_supported, |button| {
                                        button.opacity(0.5)
                                    })
                                    .when(!status_loading && status_supported, |button| {
                                        button
                                            .cursor_pointer()
                                            .hover(|style| style.bg(p::hover()))
                                            .on_click(cx.surface_listener(
                                                |shell, event: &ClickEvent, _window, cx| {
                                                    if event.standard_click() {
                                                        shell.check_mcp_status(cx);
                                                    }
                                                },
                                            ))
                                    })
                                    .child(if status_loading {
                                        self.text(T::McpStatusChecking)
                                    } else {
                                        self.text(T::McpStatusCheckButton)
                                    })),
                            ),
                    )
                    .when(!status_supported, |card| {
                        card.child(
                            div()
                                .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                .text_color(p::muted())
                                .child(self.text_with(
                                    T::McpStatusClaudeOnly,
                                    &[("agent", mcp_agent_label)],
                                )),
                        )
                    })
                    .when_some(status_body, |card, body| {
                        card.child(settings_card().overflow_hidden().child(body))
                    }),
            )
            .when(!status_supported, |root| {
                root.child(
                    div()
                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                        .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                        .text_color(p::muted())
                        .child(self.text_with(
                            T::McpUnsupportedConfig,
                            &[("agent", mcp_agent_label)],
                        )),
                )
            })
            .when(status_supported, |root| {
                root.child(
                    settings_section(self.text(T::McpJsonCardTitle), None).child(
                        settings_card()
                            .p(px(SETTINGS_ROW_PADDING_X))
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex()
                                    .items_start()
                                    .justify_between()
                                    .gap(px(16.0))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                                                    .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(p::text())
                                                    .child(self.text(if is_toml {
                                                        T::McpJsonLabelToml
                                                    } else {
                                                        T::McpJsonLabel
                                                    })),
                                            )
                                            .when_some(config_path, |header, path| {
                                                header.child(
                                                    div()
                                                        .truncate()
                                                        .font_family(p::MONO_FONT)
                                                        .text_size(px(SETTINGS_META_SIZE))
                                                        .line_height(px(SETTINGS_META_LINE_HEIGHT))
                                                        .text_color(p::muted())
                                                        .child(format!(
                                                            "{} {path}",
                                                            self.text(T::McpJsonPathLabel)
                                                        )),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                self.laid_out_for(vec!["settings.mcp.reload".into()], div()
                                                    .id("mcp-reload")
                                                    .focusable()
                                                    .tab_stop(true)
                                                    .focus_visible(p::focus_ring_style)
                                                    .h(px(SETTINGS_BUTTON_HEIGHT))
                                                    .px(px(10.0))
                                                    .flex()
                                                    .items_center()
                                                    .rounded(px(6.0))
                                                    .border_1()
                                                    .border_color(p::card_border())
                                                    .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .when(loading, |button| button.opacity(0.5))
                                                    .when(!loading, |button| {
                                                        button
                                                        .cursor_pointer()
                                                        .hover(|style| style.bg(p::hover()))
                                                        .on_click(cx.surface_listener(
                                                            |shell, event: &ClickEvent, _window, cx| {
                                                                if event.standard_click() {
                                                                    shell.ensure_mcp_loaded(true, cx);
                                                                }
                                                            },
                                                        ))
                                                    })
                                                    .child(self.text(T::ReloadButton))),
                                            )
                                            .child(
                                                self.laid_out_for(vec!["settings.mcp.save".into()], div()
                                                    .id("mcp-save")
                                                    .focusable()
                                                    .tab_stop(true)
                                                    .focus_visible(p::focus_ring_style)
                                                    .h(px(SETTINGS_BUTTON_HEIGHT))
                                                    .px(px(10.0))
                                                    .flex()
                                                    .items_center()
                                                    .rounded(px(6.0))
                                                    .border_1()
                                                    .border_color(if save_disabled {
                                                        p::card_border()
                                                    } else {
                                                        p::blue()
                                                    })
                                                    .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .when(save_disabled, |button| button.opacity(0.5))
                                                    .when(!save_disabled, |button| {
                                                        button
                                                        .cursor_pointer()
                                                        .hover(|style| style.bg(p::hover()))
                                                        .on_click(cx.surface_listener(
                                                            |shell, event: &ClickEvent, _window, cx| {
                                                                if event.standard_click() {
                                                                    shell.save_mcp_config(cx);
                                                                }
                                                            },
                                                        ))
                                                    })
                                                    .child(save_label)),
                                            ),
                                    ),
                            )
                            .when(is_toml, |card| {
                                card.child(
                                    div()
                                        .rounded(px(6.0))
                                        .bg(p::hover())
                                        .px(px(10.0))
                                        .py(px(8.0))
                                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                        .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                        .text_color(p::muted())
                                        .child(self.text(T::McpTomlInfo)),
                                )
                            })
                            .when_some(load_error, |card, error| {
                                card.child(
                                    div()
                                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                        .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                        .text_color(p::error_text())
                                        .child(format!("{}: {error}", self.text(T::McpLoadFailure))),
                                )
                            })
                            .when_some(
                                self.settings_state.mcp_panel.parse_warning.clone(),
                                |card, warning| {
                                    card.child(
                                        div()
                                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                            .text_color(p::warning())
                                            .child(warning),
                                    )
                                },
                            )
                            .when_some(
                                self.settings_state.mcp_panel.validation_error.clone(),
                                |card, error| {
                                    card.child(
                                        div()
                                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                            .text_color(p::error_text())
                                            .child(error),
                                    )
                                },
                            )
                            .when_some(
                                match &self.settings_state.mcp_panel.save {
                                    McpSaveState::Failed(error) => Some(error.clone()),
                                    McpSaveState::Idle | McpSaveState::Saving | McpSaveState::Saved => {
                                        None
                                    }
                                },
                                |card, error| {
                                    card.child(
                                        div()
                                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                            .text_color(p::error_text())
                                            .child(format!(
                                                "{}: {error}",
                                                self.text(T::McpSaveFailure)
                                            )),
                                    )
                                },
                            )
                            .child(
                                self.laid_out_for(vec!["settings.mcp.editor".into()], input_chrome(&self.settings_state.mcp_editor, cx)
                                    .rounded(px(6.0))
                                    .border_1()
                                    .border_color(p::card_border())
                                    .bg(p::canvas())
                                    .p(px(10.0))
                                    .child(self.settings_state.mcp_editor.clone())),
                            ),
                    ),
                )
            })
            .into_any_element()
    }

    pub(super) fn pi_credentials_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let busy = matches!(
            self.settings_state.pi_credentials_panel.mutation,
            PiCredentialMutationState::Saving(_) | PiCredentialMutationState::Deleting(_)
        );
        let key_present = !self
            .settings_state
            .pi_api_key_input
            .read(cx)
            .content()
            .trim()
            .is_empty();
        let provider_present = !self.selected_pi_credential_provider().is_empty();
        let options = PI_CREDENTIAL_PROVIDERS
            .iter()
            .map(|(_, label)| SharedString::from(*label))
            .chain(std::iter::once(SharedString::from(
                self.text(T::PiApiKeyProviderCustom),
            )))
            .collect::<Vec<_>>();
        let selected = if self.settings_state.pi_credentials_panel.selected_provider == "__custom__"
        {
            Some(PI_CREDENTIAL_PROVIDERS.len())
        } else {
            PI_CREDENTIAL_PROVIDERS.iter().position(|(id, _)| {
                *id == self.settings_state.pi_credentials_panel.selected_provider
            })
        };
        let toggle_shell = cx.weak_entity();
        let select_shell = cx.weak_entity();
        let provider_select = Select::new(&self.surfaces, "pi-provider-select", options, selected)
            .groups([
                (0, self.text(T::PiApiKeyProviderGroupModels).into()),
                (3, self.text(T::PiApiKeyProviderGroupOther).into()),
            ])
            .placeholder(self.text(T::PiApiKeyProviderSelect))
            .open(self.settings_state.pi_credentials_panel.provider_menu_open)
            .on_toggle(move |open, _window, cx| {
                let _ = toggle_shell.update(cx, |shell, cx| {
                    shell.settings_state.pi_credentials_panel.provider_menu_open = open;
                    cx.notify();
                });
            })
            .on_select(move |index, _window, cx| {
                let _ = select_shell.update(cx, |shell, cx| {
                    let provider = PI_CREDENTIAL_PROVIDERS
                        .get(index)
                        .map(|(id, _)| (*id).to_string())
                        .unwrap_or_else(|| "__custom__".into());
                    shell.settings_state.pi_credentials_panel.provider_menu_open = false;
                    shell.select_pi_credential_provider(provider, cx);
                });
            })
            .laid_out(
                &self.painted_accessibility,
                "settings.pi.provider-menu",
                |index| {
                    let id = PI_CREDENTIAL_PROVIDERS
                        .get(index)
                        .map_or("__custom__", |(id, _)| *id);
                    format!("settings.pi.provider:{id}")
                },
            );

        let credentials_body =
            match &self.settings_state.pi_credentials_panel.load {
                PiCredentialsLoadState::NotLoaded | PiCredentialsLoadState::Loading => div()
                    .px(px(SETTINGS_ROW_PADDING_X))
                    .py(px(SETTINGS_ROW_PADDING_Y))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                    .text_color(p::muted())
                    .child(crate::icons::spinner(13.0, p::muted()))
                    .child(self.text(T::LoadingMessage))
                    .into_any_element(),
                PiCredentialsLoadState::Failed(error) => div()
                    .px(px(SETTINGS_ROW_PADDING_X))
                    .py(px(SETTINGS_ROW_PADDING_Y))
                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                    .text_color(p::error_text())
                    .child(format!("{}: {error}", self.text(T::PiCredentialsLoadError)))
                    .into_any_element(),
                PiCredentialsLoadState::Ready(credentials) if credentials.is_empty() => div()
                    .px(px(SETTINGS_ROW_PADDING_X))
                    .py(px(SETTINGS_ROW_PADDING_Y))
                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                    .text_color(p::muted())
                    .child(self.text(T::PiApiKeyNone))
                    .into_any_element(),
                PiCredentialsLoadState::Ready(credentials) => div()
                    .flex()
                    .flex_col()
                    .children(credentials.iter().enumerate().map(|(index, credential)| {
                        let provider = credential.provider.clone();
                        let deleting = matches!(
                            &self.settings_state.pi_credentials_panel.mutation,
                            PiCredentialMutationState::Deleting(target) if target == &provider
                        );
                        div()
                            .h(px(44.0))
                            .px(px(SETTINGS_ROW_PADDING_X))
                            .flex()
                            .items_center()
                            .justify_between()
                            .border_t_1()
                            .border_color(p::card_border_alpha(0.3))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(9.0))
                                    .child(
                                        div()
                                            .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                                            .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(p::text())
                                            .child(pi_provider_label(&provider).to_string()),
                                    )
                                    .child(
                                        Badge::new(if credential.kind == "oauth" {
                                            self.text(T::PiApiKeyKindOauth)
                                        } else {
                                            self.text(T::PiApiKeyKindApiKey)
                                        })
                                        .color(BadgeColor::Neutral),
                                    ),
                            )
                            .child(
                                self.laid_out_for(
                                    vec![format!("settings.pi.delete:{provider}")],
                                    div()
                                        .id(("pi-credential-delete", index))
                                        .size(px(28.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(6.0))
                                        .border_1()
                                        .border_color(p::card_border())
                                        .when(busy, |button| button.opacity(0.45))
                                        .when(!busy, |button| {
                                            let provider = provider.clone();
                                            button
                                        .cursor_pointer()
                                        .hover(|style| style.bg(p::hover()))
                                        .on_click(cx.surface_listener(
                                            move |shell, event: &ClickEvent, _window, cx| {
                                                if event.standard_click() {
                                                    shell
                                                        .delete_pi_credential(provider.clone(), cx);
                                                }
                                            },
                                        ))
                                        })
                                        .child(if deleting {
                                            crate::icons::spinner(12.0, p::muted())
                                        } else {
                                            icon("x", 12.0, p::muted()).into_any_element()
                                        }),
                                ),
                            )
                    }))
                    .into_any_element(),
            };

        let mutation_message = match &self.settings_state.pi_credentials_panel.mutation {
            PiCredentialMutationState::Idle => None,
            PiCredentialMutationState::Saving(provider) => Some((
                false,
                self.text_with(
                    T::CredentialSaving,
                    &[("provider", pi_provider_label(provider))],
                ),
            )),
            PiCredentialMutationState::Deleting(provider) => Some((
                false,
                self.text_with(
                    T::CredentialRemoving,
                    &[("provider", pi_provider_label(provider))],
                ),
            )),
            PiCredentialMutationState::Failed(error) => Some((
                true,
                format!("{}: {error}", self.text(T::PiApiKeySaveError)),
            )),
        };

        settings_section(self.text(T::AgentsPiCredentialsTitle), None)
            .child(
                settings_card()
                    .overflow_hidden()
                    .child(settings_row(
                        self.text(T::AgentsPiApiKeysTitle),
                        Some(self.text(T::AgentsPiApiKeysDescription)),
                    ))
                    .child(credentials_body)
                    .child(
                        div()
                            .border_t_1()
                            .border_color(p::card_border_alpha(0.3))
                            .p(px(16.0))
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(div().w(px(210.0)).child(provider_select))
                                    .when(
                                        self.settings_state.pi_credentials_panel.selected_provider == "__custom__",
                                        |row| {
                                            row.child(
                                                self.laid_out_for(vec!["settings.pi.custom-provider".into()], input_chrome(&self.settings_state.pi_custom_provider_input, cx)
                                                    .w(px(150.0))
                                                    .h(px(32.0))
                                                    .flex()
                                                    .items_center()
                                                    .rounded(px(7.0))
                                                    .border_1()
                                                    .border_color(p::card_border())
                                                    .bg(p::canvas())
                                                    .px(px(8.0))
                                                    .child(self.settings_state.pi_custom_provider_input.clone())),
                                            )
                                        },
                                    )
                                    .child(
                                        self.laid_out_for(vec!["settings.pi.api-key".into()], input_chrome(&self.settings_state.pi_api_key_input, cx)
                                            .flex_1()
                                            .min_w(px(160.0))
                                            .h(px(32.0))
                                            .flex()
                                            .items_center()
                                            .rounded(px(7.0))
                                            .border_1()
                                            .border_color(p::card_border())
                                            .bg(p::canvas())
                                            .px(px(8.0))
                                            .child(self.settings_state.pi_api_key_input.clone())),
                                    )
                                    .child(
                                        self.laid_out_for(vec!["settings.pi.save".into()], div()
                                            .id("pi-api-key-save")
        .focusable().tab_stop(true).focus_visible(p::focus_ring_style)
                                            .h(px(32.0))
                                            .px(px(12.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .rounded(px(6.0))
                                            .border_1()
                                            .border_color(if busy || !provider_present || !key_present {
                                                p::card_border()
                                            } else {
                                                p::blue()
                                            })
                                            .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .when(busy || !provider_present || !key_present, |button| {
                                                button.opacity(0.45)
                                            })
                                            .when(!busy && provider_present && key_present, |button| {
                                                button
                                                    .cursor_pointer()
                                                    .hover(|style| style.bg(p::hover()))
                                                    .on_click(cx.surface_listener(|shell, event: &ClickEvent, _window, cx| {
                                                        if event.standard_click() {
                                                            shell.save_pi_api_key(cx);
                                                        }
                                                    }))
                                            })
                                            .when(busy, |button| button.child(crate::icons::spinner(12.0, p::muted())))
                                            .child(self.text(T::PiApiKeyAdd))),
                                    ),
                            )
                            .when_some(mutation_message, |form, (failed, message)| {
                                form.child(
                                    div()
                                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                        .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                        .text_color(if failed { p::error_text() } else { p::muted() })
                                        .child(message),
                                )
                            })
                            .child(
                                div()
                                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                    .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                    .text_color(p::muted())
                                    .child(self.text(T::PiApiKeyProviderHint)),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn merge_settings_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let loading = matches!(
            self.settings_state.merge_settings_panel.load,
            MergeSettingsLoadState::NotLoaded | MergeSettingsLoadState::Loading
        );
        let saving = matches!(
            self.settings_state.merge_settings_panel.save,
            MergeSettingsSaveState::Saving
        );
        let load_error = match &self.settings_state.merge_settings_panel.load {
            MergeSettingsLoadState::Failed(error) => Some(error.clone()),
            _ => None,
        };
        let save_feedback = match &self.settings_state.merge_settings_panel.save {
            MergeSettingsSaveState::Saved => Some((false, self.text(T::SavedButton).to_owned())),
            MergeSettingsSaveState::Failed(error) => Some((true, error.clone())),
            MergeSettingsSaveState::Idle | MergeSettingsSaveState::Saving => None,
        };

        settings_section(self.text(T::MergeCommitTemplateTitle), None)
            .child(
                settings_card()
                    .px(px(SETTINGS_ROW_PADDING_X))
                    .py(px(SETTINGS_ROW_PADDING_Y))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(20.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                                            .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(p::text())
                                            .child(self.text(T::MergeCommitTemplateTitle)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                            .text_color(p::muted())
                                            .child(self.text(T::MergeCommitTemplateDescription)),
                                    ),
                            )
                            .child(
                                self.laid_out_for(
                                    vec!["settings.merge.reset".into()],
                                    div()
                                        .id("merge-template-reset")
                                        .h(px(SETTINGS_BUTTON_HEIGHT))
                                        .px(px(10.0))
                                        .flex()
                                        .items_center()
                                        .rounded(px(6.0))
                                        .border_1()
                                        .border_color(p::card_border())
                                        .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .when(loading || saving, |button| button.opacity(0.45))
                                        .when(!loading && !saving, |button| {
                                            button
                                                .cursor_pointer()
                                                .hover(|style| style.bg(p::hover()))
                                                .on_click(cx.surface_listener(
                                                    |shell, event: &ClickEvent, _window, cx| {
                                                        if event.standard_click() {
                                                            shell.reset_merge_settings(cx);
                                                        }
                                                    },
                                                ))
                                        })
                                        .child(self.text(T::MergeCommitTemplateResetLabel)),
                                ),
                            ),
                    )
                    .child(
                        self.laid_out_for(
                            vec!["settings.merge.template".into()],
                            input_chrome(&self.settings_state.merge_commit_template_input, cx)
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(p::card_border())
                                .bg(p::canvas())
                                .px(px(10.0))
                                .py(px(8.0))
                                .child(self.settings_state.merge_commit_template_input.clone()),
                        ),
                    )
                    .when_some(load_error, |card, error| {
                        card.child(
                            div()
                                .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                .text_color(p::error_text())
                                .child(format!(
                                    "{}: {error}",
                                    self.text(T::MergeSettingsLoadError)
                                )),
                        )
                    })
                    .when_some(save_feedback, |card, (failed, message)| {
                        card.child(
                            div()
                                .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                .text_color(if failed { p::error_text() } else { p::added() })
                                .child(message),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(super) fn export_runtime_diagnostic_bundle(&mut self, cx: &mut Context<Self>) {
        // The host asks where to save the bundle, writes it and reveals it.
        let exported = self
            .host
            .lifecycle(ui_core::host::Lifecycle::ExportDiagnostics {
                runtime_summary: self.privacy_safe_diagnostic_export(cx),
            });
        cx.spawn(async move |shell, cx| {
            let result = exported.await;
            let _ = shell.update(cx, |shell, cx| match result {
                Ok(()) => shell.show_toast(shell.text(T::RuntimeExportSuccess).into(), false, cx),
                Err(ui_core::host::HostError::Cancelled) => {}
                Err(error) => shell.show_toast(
                    format!("{}: {error}", shell.text(T::RuntimeDiagnosticsExportError)),
                    true,
                    cx,
                ),
            });
        })
        .detach();
    }

    pub(super) fn runtime_diagnostics_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let launch = self.metrics.launch_snapshot();
        let runtime = self.metrics.runtime_snapshot();
        let distribution = |label: &'static str, sample: crate::metrics::Distribution| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .py(px(5.0))
                .child(
                    div()
                        .min_w(px(148.0))
                        .flex_none()
                        .whitespace_nowrap()
                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                        .text_color(p::muted())
                        .child(label),
                )
                .child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .font_family(p::MONO_FONT)
                        .text_size(px(SETTINGS_META_SIZE))
                        .line_height(px(SETTINGS_META_LINE_HEIGHT))
                        .text_color(p::text())
                        .child(format!(
                            "n={} · P50 {:.2}ms · P95 {:.2}ms · P99 {:.2}ms",
                            sample.count, sample.p50_ms, sample.p95_ms, sample.p99_ms
                        )),
                )
        };

        settings_section(
            self.text(T::RuntimeDiagnosticsTitle),
            Some(self.text(T::RuntimeDiagnosticsDescription)),
        )
        .child(
            settings_card()
                .p(px(SETTINGS_ROW_PADDING_X))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap(px(16.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                                        .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(p::text())
                                        .child(if runtime.enabled {
                                            self.text(T::RuntimeRecordingEnabled)
                                        } else {
                                            self.text(T::RuntimeRecordingDisabled)
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                        .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                        .text_color(p::muted())
                                        .child(if runtime.enabled {
                                            self.text_with(
                                                T::RuntimeRecordingSummary,
                                                &[
                                                    (
                                                        "samples",
                                                        &runtime.retained_samples.to_string(),
                                                    ),
                                                    (
                                                        "milestones",
                                                        &launch.milestones.len().to_string(),
                                                    ),
                                                    ("elapsed", &launch.elapsed_ms.to_string()),
                                                ],
                                            )
                                        } else {
                                            self.text(T::RuntimeRecordingHelp).to_owned()
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id("runtime-diagnostics-copy")
                                        .h(px(SETTINGS_BUTTON_HEIGHT))
                                        .px(px(10.0))
                                        .flex()
                                        .items_center()
                                        .rounded(px(6.0))
                                        .border_1()
                                        .border_color(p::card_border())
                                        .cursor_pointer()
                                        .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .hover(|style| style.bg(p::hover()))
                                        .on_click(cx.surface_listener(
                                            |shell, event: &ClickEvent, _window, cx| {
                                                if event.standard_click() {
                                                    let report =
                                                        shell.privacy_safe_diagnostic_export(cx);
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(report),
                                                    );
                                                    shell.show_toast(
                                                        "Privacy-safe diagnostics copied".into(),
                                                        false,
                                                        cx,
                                                    );
                                                }
                                            },
                                        ))
                                        .child(self.text(T::RuntimeDiagnosticsCopy)),
                                )
                                .child(
                                    div()
                                        .id("runtime-diagnostics-export")
                                        .h(px(SETTINGS_BUTTON_HEIGHT))
                                        .px(px(10.0))
                                        .flex()
                                        .items_center()
                                        .rounded(px(6.0))
                                        .border_1()
                                        .border_color(p::card_border())
                                        .cursor_pointer()
                                        .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .hover(|style| style.bg(p::hover()))
                                        .on_click(cx.surface_listener(
                                            |shell, event: &ClickEvent, _window, cx| {
                                                if event.standard_click() {
                                                    shell.export_runtime_diagnostic_bundle(cx);
                                                }
                                            },
                                        ))
                                        .child(self.text(T::RuntimeDiagnosticsExport)),
                                ),
                        ),
                )
                .child(
                    div()
                        .border_t_1()
                        .border_color(p::card_border_alpha(0.3))
                        .pt(px(8.0))
                        .child(distribution(
                            self.text(T::RuntimeFrameConstruction),
                            runtime.frame,
                        ))
                        .child(distribution(
                            self.text(T::RuntimeNativePresent),
                            runtime.present,
                        ))
                        .child(distribution(
                            self.text(T::RuntimeInputLatency),
                            runtime.input,
                        ))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(12.0))
                                .py(px(5.0))
                                .child(
                                    div()
                                        .min_w(px(190.0))
                                        .flex_none()
                                        .whitespace_nowrap()
                                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                        .text_color(p::muted())
                                        .child(self.text(T::RuntimeDiagnosticsBudgets)),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .whitespace_nowrap()
                                        .font_family(p::MONO_FONT)
                                        .text_size(px(SETTINGS_META_SIZE))
                                        .line_height(px(SETTINGS_META_LINE_HEIGHT))
                                        .text_color(p::text())
                                        .child(self.text_with(
                                            T::RuntimeBudgetCounts,
                                            &[
                                                (
                                                    "frame",
                                                    &runtime.frame_budget_exceeded.to_string(),
                                                ),
                                                (
                                                    "present",
                                                    &runtime.present_budget_exceeded.to_string(),
                                                ),
                                                (
                                                    "input",
                                                    &runtime.input_budget_exceeded.to_string(),
                                                ),
                                                ("dirty", &runtime.max_dirty_surfaces.to_string()),
                                            ],
                                        )),
                                ),
                        ),
                )
                .child(
                    div()
                        .rounded(px(6.0))
                        .bg(p::hover())
                        .px(px(10.0))
                        .py(px(8.0))
                        .text_size(px(SETTINGS_META_SIZE))
                        .line_height(px(SETTINGS_META_LINE_HEIGHT))
                        .text_color(p::muted())
                        .child(self.text(T::RuntimeDiagnosticsPrivacy)),
                ),
        )
        .into_any_element()
    }

    fn worktree_list(
        &self,
        indices: Vec<usize>,
        cleaning: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let shell = cx.weak_entity();
        let panel = &self.settings_state.worktree_diagnostics_panel;
        let id = SharedString::from(format!(
            "worktree-list-{:?}-{}",
            panel.project_filter, panel.finished_only
        ));
        let height = worktree_list_height(indices.len());
        gpui::uniform_list(id, indices.len(), move |range, _, cx| {
            shell
                .update(cx, |shell, cx| {
                    let panel = &shell.settings_state.worktree_diagnostics_panel;
                    let WorktreeDiagnosticsLoadState::Ready(payload) = &panel.load else {
                        return Vec::new();
                    };
                    indices[range]
                        .iter()
                        .filter_map(|&index| {
                            let entry = panel.entries().get(index)?;
                            Some(shell.worktree_row(index, entry, &payload.sizes, cleaning, cx))
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
        .w_full()
        .h(px(height))
        .flex_none()
    }

    fn worktree_row(
        &self,
        index: usize,
        entry: &backend_protocol::WorktreeEntryInfo,
        sizes: &crate::services::WorktreeSizesState,
        cleaning: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let panel = &self.settings_state.worktree_diagnostics_panel;
        let locale = self.locale();
        let path = entry.path.clone();
        let delete_path = entry.path.clone();
        let selected = panel.selected_paths.contains(&entry.path);
        let size = match sizes {
            crate::services::WorktreeSizesState::Ready(sizes) => sizes
                .sizes
                .get(&entry.path)
                .map(|bytes| format_byte_size(*bytes))
                .unwrap_or_else(|| "—".into()),
            crate::services::WorktreeSizesState::Loading => {
                self.text(T::DeveloperWorktreeCalculatingSize).into()
            }
            crate::services::WorktreeSizesState::Failed(_) => "—".into(),
        };
        let activity_label = worktree_activity_label(entry.activity, locale);
        let activity_color = match entry.activity {
            backend_protocol::WorktreeActivity::Finished => p::muted(),
            backend_protocol::WorktreeActivity::Active => p::blue(),
            backend_protocol::WorktreeActivity::Unknown => p::chevron(),
        };
        self.laid_out_for(
            vec![format!("settings.worktree.toggle:{}", entry.path)],
            div()
                .id(("worktree-entry", index))
                .w_full()
                .h(px(WORKTREE_ROW_HEIGHT))
                .px(px(SETTINGS_ROW_PADDING_X))
                .py(px(8.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .border_t_1()
                .border_color(p::card_border_alpha(0.3))
                .when(selected, |row| row.bg(p::primary_alpha(0.08)))
                .when(!cleaning, |row| {
                    row.cursor_pointer()
                        .hover(|style| style.bg(p::hover()))
                        .on_click(cx.surface_listener(
                            move |shell, event: &ClickEvent, _window, cx| {
                                if event.standard_click() {
                                    shell.toggle_worktree_cleanup_path(path.clone(), cx);
                                }
                            },
                        ))
                })
                .child(
                    div()
                        .w(px(16.0))
                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                        .text_color(if selected { p::blue() } else { p::muted() })
                        .child(if selected { "☑" } else { "☐" }),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                                .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p::text())
                                .child(entry.name.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .font_family(p::MONO_FONT)
                                .text_size(px(SETTINGS_META_SIZE))
                                .line_height(px(SETTINGS_META_LINE_HEIGHT))
                                .text_color(p::muted())
                                .child(entry.path.clone()),
                        ),
                )
                .when_some(entry.modified_at.as_deref(), |row, modified| {
                    row.child(
                        div()
                            .text_size(px(SETTINGS_META_SIZE))
                            .text_color(p::muted())
                            .child(crate::settings_policy::worktree_modified_time(modified)),
                    )
                })
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .when_some(entry.project.clone(), |meta, project| {
                            meta.child(
                                div()
                                    .text_size(px(SETTINGS_META_SIZE))
                                    .text_color(p::muted())
                                    .child(project),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(SETTINGS_META_SIZE))
                                .text_color(activity_color)
                                .child(activity_label),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                        .text_color(p::muted())
                        .child(size),
                )
                .child(
                    self.laid_out_for(
                        vec![format!("settings.worktree.delete:{}", entry.path)],
                        div()
                            .id(("worktree-delete", index))
                            .h(px(26.0))
                            .px(px(8.0))
                            .flex()
                            .items_center()
                            .rounded(px(5.0))
                            .border_1()
                            .border_color(p::card_border())
                            .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(p::error_text())
                            .when(cleaning, |button| button.opacity(0.45))
                            .when(!cleaning, |button| {
                                button.on_click(cx.surface_listener(
                                    move |shell, event: &ClickEvent, _window, cx| {
                                        if event.standard_click() {
                                            shell.confirm_worktree_cleanup(
                                                vec![delete_path.clone()],
                                                cx,
                                            );
                                            cx.stop_propagation();
                                        }
                                    },
                                ))
                            })
                            .child(self.text(T::DeleteButton)),
                    ),
                ),
        )
    }

    pub(super) fn worktree_diagnostics_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let loading = matches!(
            self.settings_state.worktree_diagnostics_panel.load,
            WorktreeDiagnosticsLoadState::NotLoaded | WorktreeDiagnosticsLoadState::Loading
        );
        let cleaning = matches!(
            self.settings_state.worktree_diagnostics_panel.cleanup,
            WorktreeCleanupState::Cleaning
        );
        let cleanup_feedback = match &self.settings_state.worktree_diagnostics_panel.cleanup {
            WorktreeCleanupState::Succeeded(result) => Some((
                false,
                self.text_with(
                    T::DeveloperWorktreeCleanupSuccess,
                    &[
                        ("count", &result.deleted_count.to_string()),
                        ("size", &format_byte_size(result.freed_bytes)),
                    ],
                ),
            )),
            WorktreeCleanupState::Failed(error) => Some((true, error.clone())),
            WorktreeCleanupState::Idle | WorktreeCleanupState::Cleaning => None,
        };

        let body = match &self.settings_state.worktree_diagnostics_panel.load {
            WorktreeDiagnosticsLoadState::NotLoaded | WorktreeDiagnosticsLoadState::Loading => {
                div()
                    .px(px(SETTINGS_ROW_PADDING_X))
                    .py(px(SETTINGS_ROW_PADDING_Y))
                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                    .text_color(p::muted())
                    .child(self.text(T::LoadingMessage))
                    .into_any_element()
            }
            WorktreeDiagnosticsLoadState::Failed(error) => div()
                .px(px(SETTINGS_ROW_PADDING_X))
                .py(px(SETTINGS_ROW_PADDING_Y))
                .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                .text_color(p::error_text())
                .child(format!(
                    "{}: {error}",
                    self.text(T::DeveloperWorktreeLoadError)
                ))
                .into_any_element(),
            WorktreeDiagnosticsLoadState::Ready(payload) => {
                let panel = &self.settings_state.worktree_diagnostics_panel;
                let total_size = match &payload.sizes {
                    crate::services::WorktreeSizesState::Loading => {
                        self.text(T::DeveloperWorktreeCalculatingSize).into()
                    }
                    crate::services::WorktreeSizesState::Ready(sizes) => {
                        format_byte_size(sizes.total_size_bytes)
                    }
                    crate::services::WorktreeSizesState::Failed(_) => {
                        self.text(T::WorktreeSizeUnavailable).into()
                    }
                };
                let (visible, projects) = worktree_listing(panel);
                let selected_count = visible
                    .iter()
                    .filter(|&&i| panel.selected_paths.contains(&panel.entries()[i].path))
                    .count();
                let all_selected = !visible.is_empty() && selected_count == visible.len();

                let finished_only = panel.finished_only;
                let locale = self.locale();
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px(px(SETTINGS_ROW_PADDING_X))
                            .py(px(12.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .child(
                                        div()
                                            .text_size(px(SETTINGS_META_SIZE))
                                            .text_color(p::muted())
                                            .child(self.text(T::DeveloperWorktreeBaseDir)),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .font_family(p::MONO_FONT)
                                            .text_size(px(SETTINGS_META_SIZE))
                                            .line_height(px(SETTINGS_META_LINE_HEIGHT))
                                            .text_color(p::text())
                                            .child(payload.info.base_dir.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(p::text())
                                    .child(total_size),
                            ),
                    )
                    .when(!panel.entries().is_empty(), |list| {
                        list.child(
                            div()
                                .px(px(14.0))
                                .py(px(8.0))
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.0))
                                .border_t_1()
                                .border_color(p::card_border_alpha(0.3))
                                .when(projects.len() > 1, |row| {
                                    let mut chips = div().w_full().min_w_0().flex_wrap()
                                        .flex()
                                        .items_center()
                                        .gap(px(2.0))
                                        .p(px(2.0))
                                        .rounded(px(4.0))
                                        .border_1()
                                        .border_color(p::card_border())
                                        .child(self.worktree_project_filter_button(
                                            "worktree-project-all".into(),
                                            None,
                                            locale.text(M::WorktreeFilterAllProjects).into(),
                                            Some(panel.entries().len()),
                                            cx,
                                        ));
                                    for (index, (project, count)) in projects.into_iter().enumerate() {
                                        chips = chips.child(self.worktree_project_filter_button(
                                            SharedString::from(format!("worktree-project-{index}")),
                                            Some(project.to_owned()),
                                            project.to_owned().into(),
                                            Some(count),
                                            cx,
                                        ));
                                    }
                                    row.child(chips)
                                })
                                .child(
                                    self.laid_out_for(vec!["settings.worktrees.finished-only".into()], div()
                                        .id("worktree-finished-only")
        .focusable().tab_stop(true).focus_visible(p::focus_ring_style)
                                        .h(px(26.0))
                                        .px(px(8.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .rounded(px(4.0))
                                        .border_1()
                                        .border_color(p::card_border())
                                        .text_size(px(SETTINGS_META_SIZE))
                                        .text_color(if finished_only {
                                            p::text()
                                        } else {
                                            p::muted()
                                        })
                                        .when(finished_only, |chip| chip.bg(p::hover()))
                                        .cursor_pointer()
                                        .hover(|style| style.text_color(p::text()))
                                        .on_click(cx.surface_listener(
                                            |shell, event: &ClickEvent, _window, cx| {
                                                if event.standard_click() {
                                                    shell.toggle_worktree_finished_only(cx);
                                                }
                                            },
                                        ))
                                        .child(if finished_only { "☑" } else { "☐" })
                                        .child(locale.text(M::WorktreeFilterFinishedOnly))),
                                ),
                        )
                    })
                    .when(panel.entries().is_empty(), |list| {
                        list.child(
                            div()
                                .px(px(SETTINGS_ROW_PADDING_X))
                                .py(px(SETTINGS_ROW_PADDING_Y))
                                .border_t_1()
                                .border_color(p::card_border_alpha(0.3))
                                .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                .text_color(p::muted())
                                .child(self.text(T::DeveloperWorktreeEmpty)),
                        )
                    })
                    .when(!panel.entries().is_empty() && visible.is_empty(), |list| {
                        list.child(
                            div()
                                .px(px(SETTINGS_ROW_PADDING_X))
                                .py(px(SETTINGS_ROW_PADDING_Y))
                                .border_t_1()
                                .border_color(p::card_border_alpha(0.3))
                                .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                .text_color(p::muted())
                                .child(locale.text(M::WorktreeFilterEmpty)),
                        )
                    })
                    .when(!visible.is_empty(), |list| {
                        list.child(
                            self.laid_out_for(vec!["settings.worktrees.select-all".into()], div()
                                .id("worktree-select-all")
        .focusable().tab_stop(true).focus_visible(p::focus_ring_style)
                                .h(px(36.0))
                                .px(px(SETTINGS_ROW_PADDING_X))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .border_t_1()
                                .border_color(p::card_border_alpha(0.3))
                                .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                .text_color(p::muted())
                                .when(!cleaning, |row| {
                                    row.cursor_pointer()
                                        .hover(|style| style.bg(p::hover()))
                                        .on_click(cx.surface_listener(
                                            |shell, event: &ClickEvent, _window, cx| {
                                                if event.standard_click() {
                                                    shell.select_all_worktree_cleanup_paths(cx);
                                                }
                                            },
                                        ))
                                })
                                .child(if all_selected { "☑" } else { "☐" })
                                .child(if selected_count == 0 {
                                    self.text(T::DeveloperWorktreeSelectAll).to_owned()
                                } else {
                                    self.text_with(
                                        T::DeveloperWorktreeSelectedCount,
                                        &[("count", &selected_count.to_string())],
                                    )
                                })
                                .child(div().flex_1())
                                .when(!visible.is_empty(), |row| {
                                    row.child(
                                        self.laid_out_for(vec!["settings.worktrees.clean-selected".into(), "settings.worktrees.clean-all".into()], div()
                                            .id("worktree-delete-selected")
        .focusable().tab_stop(true).focus_visible(p::focus_ring_style)
                                            .h(px(26.0))
                                            .px(px(9.0))
                                            .flex()
                                            .items_center()
                                            .rounded(px(5.0))
                                            .border_1()
                                            .border_color(p::card_border())
                                            .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(p::error_text())
                                            .when(cleaning, |button| button.opacity(0.45))
                                            .when(!cleaning, |button| {
                                                button.cursor_pointer().on_click(cx.surface_listener(
                                                    move |shell, event: &ClickEvent, _window, cx| {
                                                        if event.standard_click() {
                                                            let paths = shell.settings_state.worktree_diagnostics_panel.selected_visible_paths();
                                                            if paths.len() != selected_count {
                                                                return;
                                                            }
                                                            shell.confirm_worktree_cleanup(
                                                                paths,
                                                                cx,
                                                            );
                                                            cx.stop_propagation();
                                                        }
                                                    },
                                                ))
                                            })
                                            .child(if selected_count == 0 { self.text(T::DeveloperWorktreeCleanupAll).to_owned() } else { self.text_with(T::DeveloperWorktreeCleanupSelected, &[("count", &selected_count.to_string())]) })),
                                    )
                                })),
                        )
                        .child(self.worktree_list(visible, cleaning, cx))

                    })
                    .into_any_element()
            }
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(SETTINGS_SECTION_GAP))
            .child(self.archived_limit_section(cx))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .px(px(2.0))
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap(px(16.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(SETTINGS_SECTION_TITLE_SIZE))
                                            .line_height(px(SETTINGS_SECTION_TITLE_LINE_HEIGHT))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(p::text())
                                            .child(self.text(T::DeveloperWorktreeTitle)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                                            .text_color(p::muted())
                                            .child(self.text(T::DeveloperWorktreeDescription)),
                                    ),
                            )
                            .child(
                                self.laid_out_for(
                                    vec!["settings.worktrees.reload".into()],
                                    div()
                                        .id("worktrees-reload")
                                        .h(px(SETTINGS_BUTTON_HEIGHT))
                                        .px(px(10.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .rounded(px(6.0))
                                        .border_1()
                                        .border_color(p::card_border())
                                        .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .when(loading || cleaning, |button| button.opacity(0.45))
                                        .when(!loading && !cleaning, |button| {
                                            button
                                                .cursor_pointer()
                                                .hover(|style| style.bg(p::hover()))
                                                .on_click(cx.surface_listener(
                                                    |shell, event: &ClickEvent, _window, cx| {
                                                        if event.standard_click() {
                                                            shell
                                                                .ensure_worktree_diagnostics_loaded(
                                                                    true, cx,
                                                                );
                                                        }
                                                    },
                                                ))
                                        })
                                        .child(icon("refresh-cw", 12.0, p::muted()))
                                        .child(self.text(T::ReloadButton)),
                                ),
                            ),
                    )
                    .child(settings_card().overflow_hidden().child(body).when_some(
                        cleanup_feedback,
                        |card, (failed, message)| {
                            card.child(
                                div()
                                    .px(px(SETTINGS_ROW_PADDING_X))
                                    .py(px(10.0))
                                    .border_t_1()
                                    .border_color(p::card_border_alpha(0.3))
                                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                    .text_color(if failed { p::error_text() } else { p::added() })
                                    .child(message),
                            )
                        },
                    )),
            )
            .into_any_element()
    }

    pub(super) fn beta_rows(&self) -> Vec<(&'static str, bool, (T, T))> {
        let registry = self.settings_state.feature_flags_panel.load.registry();
        [
            "session_references_popover",
            "edge_toolbar",
            crate::remote_hosts::BETA_KEY,
        ]
        .into_iter()
        .filter_map(|key| {
            // Remote hosts is offered by the shell itself, as Cloud is: its
            // registry default stays off, and only this switch opts in.
            let offered = key == crate::remote_hosts::BETA_KEY
                || registry
                    .iter()
                    .find(|flag| flag.key == key)
                    .map(|flag| flag.enabled)
                    .unwrap_or(true);
            crate::settings_policy::beta_copy(key, offered).map(|copy| (key, offered, copy))
        })
        .collect()
    }

    pub(super) fn feature_flags_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let offered = self.beta_rows();
        settings_section(
            self.text(T::BetaFeaturesTitle),
            Some(self.text(T::BetaFeaturesDescription)),
        )
        .child(self.cloud_access_row(cx))
        .child(
            settings_card().children(offered.into_iter().enumerate().map(
                |(index, (key, offered, (title, description)))| {
                    let key = key.to_string();
                    let enabled = self.feature_flag_enabled(&key, offered);
                    settings_row(self.text(title), Some(self.text(description)))
                        .when(index > 0, |row| {
                            row.border_t_1().border_color(p::card_border_alpha(0.3))
                        })
                        .child(self.laid_out_for(
                            vec![format!(
                                "settings.flag.value:{key}:{}",
                                if enabled { "off" } else { "on" }
                            )],
                            crate::settings_view::switch(
                                SharedString::from(format!("beta-feature-{index}")),
                                enabled,
                                false,
                                cx.surface_listener(move |shell, _event, _window, cx| {
                                    shell.set_feature_flag_override(key.clone(), Some(!enabled), cx)
                                }),
                            ),
                        ))
                },
            )),
        )
        .into_any_element()
    }

    pub(super) fn developer_flags_content(&self, cx: &mut Context<Self>) -> AnyElement {
        if !cfg!(debug_assertions) {
            return div().into_any_element();
        }
        settings_section(self.text(T::DeveloperFlagsTitle), None)
            .child(
                div()
                    .id("developer-flags-reset")
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                    .text_color(p::muted())
                    .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.clear_dev_flag_overrides(cx)
                    }))
                    .child(self.text(T::DeveloperFlagsResetOverrides)),
            )
            .child(
                settings_card().children(
                    self.settings_state
                        .feature_flags_panel
                        .load
                        .registry()
                        .iter()
                        .enumerate()
                        .map(|(index, flag)| {
                            let key = flag.key.clone();
                            let current = self
                                .settings_state
                                .feature_flags_panel
                                .dev_overrides
                                .get(&key)
                                .copied();
                            div()
                                .px(px(SETTINGS_ROW_PADDING_X))
                                .py(px(12.0))
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .when(index > 0, |row| {
                                    row.border_t_1().border_color(p::card_border_alpha(0.3))
                                })
                                .child(
                                    div()
                                        .font_family(p::MONO_FONT)
                                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                                        .child(key.clone()),
                                )
                                .child(
                                    div().flex().gap(px(8.0)).children(
                                        [
                                            (None, T::DeveloperFlagsFollowResolved),
                                            (Some(true), T::DeveloperFlagsForceOn),
                                            (Some(false), T::DeveloperFlagsForceOff),
                                        ]
                                        .into_iter()
                                        .enumerate()
                                        .map(
                                            |(choice, (value, label))| {
                                                let key = key.clone();
                                                div()
                                                    .id((
                                                        SharedString::from(format!(
                                                            "dev-flag-{index}"
                                                        )),
                                                        choice,
                                                    ))
                                                    .focusable()
                                                    .tab_stop(true)
                                                    .px(px(8.0))
                                                    .py(px(5.0))
                                                    .rounded(px(5.0))
                                                    .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
                                                    .when(current == value, |button| {
                                                        button
                                                            .bg(p::hover())
                                                            .font_weight(gpui::FontWeight::MEDIUM)
                                                    })
                                                    .cursor_pointer()
                                                    .on_click(cx.surface_listener(
                                                        move |shell, _event, _window, cx| {
                                                            shell.set_dev_flag_override(
                                                                key.clone(),
                                                                value,
                                                                cx,
                                                            )
                                                        },
                                                    ))
                                                    .child(self.text_with(
                                                        label,
                                                        &[(
                                                            "value",
                                                            self.text(if flag.enabled {
                                                                T::DeveloperFlagsOn
                                                            } else {
                                                                T::DeveloperFlagsOff
                                                            }),
                                                        )],
                                                    ))
                                            },
                                        ),
                                    ),
                                )
                        }),
                ),
            )
            .into_any_element()
    }

    pub(super) fn agents_settings_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let agents = self.agents.read(cx);
        let profile_error = match agents.profile_update() {
            ExecutorProfileUpdateState::Failed(error) => Some(error.clone()),
            ExecutorProfileUpdateState::Idle | ExecutorProfileUpdateState::Saving => {
                match agents.catalog() {
                    ExecutorCatalogState::Failed(error) => Some(error.clone()),
                    _ => None,
                }
            }
        };
        let cli_status = agents.cli_status().clone();
        let cli_loading = cli_status.is_loading();
        let statuses = cli_status.status();
        let mut installed = Vec::new();
        let mut missing = Vec::new();
        for agent in BaseCodingAgent::ALL {
            if let Some(status) = statuses.and_then(|response| {
                response
                    .agents
                    .iter()
                    .find(|status| status.name == agent.cli_name())
            }) {
                if status.found {
                    installed.push(self.launch_agent_row(status, cx));
                } else {
                    missing.push(self.launch_agent_row(status, cx));
                }
            }
        }
        let count = installed.len();
        let installed_section = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .text_size(px(SETTINGS_SECTION_TITLE_SIZE))
                            .line_height(px(SETTINGS_SECTION_TITLE_LINE_HEIGHT))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(self.text(T::AgentsInstalledTitle))
                            .when(statuses.is_some(), |heading| {
                                heading.child(
                                    div()
                                        .ml(px(8.0))
                                        .text_size(px(SETTINGS_META_SIZE))
                                        .font_weight(gpui::FontWeight::NORMAL)
                                        .text_color(p::muted())
                                        .child(
                                            self.text(T::AgentsInstalledCount)
                                                .replace("{count}", &count.to_string()),
                                        ),
                                )
                            }),
                    )
                    .child(agents::refresh_button(self, cli_loading, cx)),
            )
            .when(cli_loading && statuses.is_none(), |section| {
                section.child(
                    div()
                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                        .text_color(p::muted())
                        .child(self.text(T::AgentsCliStatusLoading)),
                )
            })
            .when(
                matches!(cli_status, CliStatusState::Failed { .. }),
                |section| {
                    section.child(
                        div()
                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                            .text_color(p::error_text())
                            .child(self.text(T::AgentsCliStatusLoadError)),
                    )
                },
            )
            .when(self.settings_state.agent_launch.load_failed(), |section| {
                section.child(
                    div()
                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                        .text_color(p::error_text())
                        .child(self.text(T::AgentsLaunchArgsLoadError)),
                )
            })
            .when_some(profile_error, |section, error| {
                section.child(
                    div()
                        .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                        .text_color(p::error_text())
                        .child(error),
                )
            })
            .children(installed);
        let missing_section = (!missing.is_empty())
            .then(|| settings_section(self.text(T::AgentsMissingTitle), None).children(missing));

        let chro_cli_section = settings_section(
            self.text(T::ChroCliTitle),
            Some(self.text(T::ChroCliDescription)),
        )
        .child(settings_card().overflow_hidden().child(
            settings_row(self.text(T::ChroCliCommandLabel), None).child(div().min_w_0().child(
                self.cli_registration_control(Some(&self.cli_registration), false, true, cx),
            )),
        ));

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(SETTINGS_SECTION_GAP))
            .child(settings_page_header(
                self.text(T::SettingsTabsAgents),
                Some(self.text(T::AgentsSettingsDescription).into()),
            ))
            .child(self.default_profile_section(cx))
            .child(installed_section)
            .children(missing_section)
            .child(chro_cli_section)
            .into_any_element()
    }

    /// Failure strip under the appearance rows: a theme that could not be
    /// loaded or saved must not fail silently.
    pub(super) fn appearance_error_content(&self, cx: &App) -> Option<AnyElement> {
        let AppearanceConfigState::Failed { error, .. } = self.settings.read(cx).appearance()
        else {
            return None;
        };
        Some(
            div()
                .w_full()
                .border_t_1()
                .border_color(p::card_border_alpha(0.3))
                .px(px(SETTINGS_ROW_PADDING_X))
                .py(px(9.0))
                .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                .text_color(p::error_text())
                .child(format!("{}: {error}", self.text(T::AppearanceSaveError)))
                .into_any_element(),
        )
    }
}

/// Agents whose MCP server list chro can read and write (pi has no
/// chro-managed MCP config).
pub(super) const MCP_TARGET_EXECUTORS: [BaseCodingAgent; 6] = [
    BaseCodingAgent::ClaudeCode,
    BaseCodingAgent::Codex,
    BaseCodingAgent::Gemini,
    BaseCodingAgent::Grok,
    BaseCodingAgent::Pi,
    BaseCodingAgent::Antigravity,
];

impl ChroShell {
    /// Localized display name of an agent, shared by every settings and
    /// onboarding surface that lists agents.
    pub(super) fn executor_option_label(&self, executor: BaseCodingAgent) -> &'static str {
        match executor {
            BaseCodingAgent::ClaudeCode => self.text(T::McpExecutorOptionClaude),
            BaseCodingAgent::Codex => self.text(T::McpExecutorOptionCodex),
            BaseCodingAgent::Pi => self.text(T::McpExecutorOptionPi),
            BaseCodingAgent::Gemini => self.text(T::McpExecutorOptionGemini),
            BaseCodingAgent::Grok => self.text(T::McpExecutorOptionGrok),
            BaseCodingAgent::Antigravity => "Antigravity",
            BaseCodingAgent::Hermes => "Hermes",
        }
    }
}
