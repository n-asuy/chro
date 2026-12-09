//! Pure workspace presentation and interaction decisions.

pub fn activation_needs_window(
    window_count: usize,
    tray: bool,
    link: bool,
    second_launch: bool,
) -> bool {
    window_count == 0 && (tray || link || second_launch)
}

pub fn preview_width(loading: bool, turn_count: usize) -> f32 {
    if loading || turn_count > 1 {
        632.0
    } else {
        460.0
    }
}

pub fn sidebar_project_to_reveal(
    task: Option<backend_protocol::TaskId>,
    project: Option<backend_protocol::ProjectId>,
) -> Option<backend_protocol::ProjectId> {
    task.is_none().then_some(project).flatten()
}

/// GPUI emits one keyboard click on Enter/Space release for focused controls.
/// Handling the corresponding key-down separately would activate a toggle twice.
pub fn header_activates(event: &gpui::ClickEvent) -> bool {
    event.standard_click()
}

/// What the platform folder dialog for opening a workspace produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceFolderChoice {
    Open(String),
    Cancelled,
    Failed(String),
}

/// Interpret the platform folder dialog's reply. A dropped reply channel means
/// the dialog went away without an answer, which is a cancellation.
pub fn workspace_folder_choice<E: std::fmt::Display, C>(
    reply: Result<Result<Option<Vec<std::path::PathBuf>>, E>, C>,
) -> WorkspaceFolderChoice {
    match reply {
        Ok(Ok(paths)) => paths
            .and_then(|paths| paths.into_iter().next())
            .map_or(WorkspaceFolderChoice::Cancelled, |path| {
                WorkspaceFolderChoice::Open(path.to_string_lossy().into_owned())
            }),
        Ok(Err(error)) => WorkspaceFolderChoice::Failed(error.to_string()),
        Err(_) => WorkspaceFolderChoice::Cancelled,
    }
}

pub fn native_panes_covered(modal: bool, dragging: bool) -> bool {
    modal || dragging
}

pub fn dock_tooltip(left: bool, collapsed: bool) -> ui_core::i18n::TranslationKey {
    use ui_core::i18n::TranslationKey as T;
    match (left, collapsed) {
        (true, true) => T::OpenSidebar,
        (true, false) => T::CloseSidebar,
        (false, true) => T::WorkspaceOpenRightDock,
        (false, false) => T::WorkspaceCloseRightDock,
    }
}

pub fn palette_section_key(section: workspace::PaletteSectionId) -> ui_core::i18n::TranslationKey {
    use ui_core::i18n::TranslationKey as T;
    match section {
        workspace::PaletteSectionId::Commands => T::CommandPaletteCommands,
        workspace::PaletteSectionId::Attention => T::CommandPaletteAttention,
        workspace::PaletteSectionId::Recent => T::CommandPaletteRecent,
        workspace::PaletteSectionId::Projects => T::CommandPaletteProjects,
        workspace::PaletteSectionId::Sessions => T::CommandPaletteSessions,
    }
}

pub fn palette_session_title(title: &str, unresolved: &str) -> String {
    if title.trim().is_empty() {
        unresolved.into()
    } else {
        title.into()
    }
}

pub fn empty_pane_draft(pane: workspace::PaneId) -> workspace::Tab {
    let mut tab = workspace::Tab::new(workspace::TabKind::Session {
        task_id: None,
        run_id: None,
    });
    tab.id = workspace::TabId(pane.as_uuid());
    tab
}

/// Where a pane's tab strip lives. The only visible pane (a single pane, or
/// the focused pane while maximized) lifts its strip into the window title
/// bar; panes of a visible split carry the strip inside their own card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabStripPlacement {
    TitleBar,
    Card,
}

pub fn tab_strip_placement(single_pane: bool, pane_maximized: bool) -> TabStripPlacement {
    if single_pane || pane_maximized {
        TabStripPlacement::TitleBar
    } else {
        TabStripPlacement::Card
    }
}

pub fn session_tab_running(
    kind: &workspace::TabKind,
    active_tasks: impl IntoIterator<Item = backend_protocol::TaskId>,
) -> bool {
    match kind {
        workspace::TabKind::Session {
            task_id: Some(task),
            ..
        } => active_tasks.into_iter().any(|active| active == *task),
        _ => false,
    }
}

pub fn window_title(project: Option<&str>, resource: Option<&str>) -> String {
    let project = project.map(str::trim).filter(|value| !value.is_empty());
    let resource = resource.map(str::trim).filter(|value| !value.is_empty());
    match (project, resource) {
        (Some(project), Some(resource)) => format!("{project} | {resource}"),
        (Some(project), None) => project.into(),
        (None, Some(resource)) => resource.into(),
        (None, None) => "Chro".into(),
    }
}

pub fn split_drop_edge(width: f32, height: f32, x: f32, y: f32) -> workspace::DropEdge {
    use workspace::DropEdge;
    if x > width * 0.3 && x < width * 0.7 && y > height * 0.3 && y < height * 0.7 {
        return DropEdge::Center;
    }
    [
        (DropEdge::Left, x),
        (DropEdge::Right, width - x),
        (DropEdge::Top, y),
        (DropEdge::Bottom, height - y),
    ]
    .into_iter()
    .min_by(|(_, a), (_, b)| a.total_cmp(b))
    .unwrap()
    .0
}

/// Left, top, width and height as fractions of the destination pane.
pub fn split_drop_region(edge: workspace::DropEdge) -> [f32; 4] {
    use workspace::DropEdge;
    match edge {
        DropEdge::Left => [0.0, 0.0, 0.5, 1.0],
        DropEdge::Right => [0.5, 0.0, 0.5, 1.0],
        DropEdge::Top => [0.0, 0.0, 1.0, 0.5],
        DropEdge::Bottom => [0.0, 0.5, 1.0, 0.5],
        DropEdge::Center => [0.0, 0.0, 1.0, 1.0],
    }
}

pub fn running_badge(collapsed: bool, count: usize) -> Option<String> {
    (collapsed && count > 0).then(|| {
        if count > 99 {
            "99+".into()
        } else {
            count.to_string()
        }
    })
}

pub fn primary_workspace_modifier(platform: bool, control: bool) -> bool {
    platform || control
}

/// Whether the empty workspace area shows a progress spinner: only while a
/// workspace is actually opening. The startup choice of a workspace waits for
/// onboarding to close; that wait is not progress, and a spinner behind the
/// onboarding dialog would repaint the window on every frame for nothing.
pub fn landing_shows_progress(
    startup_workspace_resolved: bool,
    onboarding_open: bool,
    workspace_opening: bool,
) -> bool {
    workspace_opening || (!startup_workspace_resolved && !onboarding_open)
}

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = chro_window, no_json)]
/// Open a workspace in a window: an existing one, the current empty one,
/// or a new one, as the host decides.
pub struct OpenProjectWindow {
    pub workspace_path: String,
    pub route_path: Option<String>,
    pub reuse_current_window: Option<bool>,
}

/// Mirror the pinned shell's path key normalization used to deduplicate
/// workspace windows across slash styles and trailing separators.
pub fn normalize_workspace_path_for_key(workspace_path: &str) -> Option<String> {
    let trimmed = workspace_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.replace('\\', "/");
    let without_trailing =
        if normalized == "/" || (normalized.len() == 3 && normalized.ends_with(":/")) {
            normalized
        } else {
            normalized.trim_end_matches('/').to_owned()
        };
    Some(if cfg!(target_os = "windows") {
        without_trailing.to_lowercase()
    } else {
        without_trailing
    })
}

pub fn normalize_route_path(route_path: Option<&str>) -> String {
    let Some(trimmed) = route_path.map(str::trim).filter(|value| !value.is_empty()) else {
        return "/".into();
    };
    if trimmed.contains(':') {
        let head = trimmed.split(':').next().unwrap_or_default();
        if head.starts_with(char::is_alphabetic)
            && head
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '-')
        {
            return "/".into();
        }
    }
    if trimmed.starts_with('/') {
        trimmed.to_owned()
    } else {
        format!("/{trimmed}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_keys_match_the_pinned_pool() {
        assert_eq!(
            normalize_workspace_path_for_key(" /tmp/chro/ "),
            Some("/tmp/chro".into())
        );
        assert_eq!(normalize_workspace_path_for_key("/"), Some("/".into()));
        assert_eq!(normalize_workspace_path_for_key(""), None);
    }

    #[test]
    fn route_normalization_rejects_external_schemes() {
        assert_eq!(normalize_route_path(None), "/");
        assert_eq!(normalize_route_path(Some("project/one")), "/project/one");
        assert_eq!(normalize_route_path(Some("/task/two")), "/task/two");
        assert_eq!(normalize_route_path(Some("https://example.com")), "/");
        assert_eq!(normalize_route_path(Some("chro:task")), "/");
    }

    #[test]
    fn the_landing_spins_only_while_a_workspace_opens() {
        // Startup selection pending, nothing in the way: it is about to open.
        assert!(landing_shows_progress(false, false, false));
        // Onboarding holds the startup selection back: nothing is loading.
        assert!(!landing_shows_progress(false, true, false));
        // A workspace the user picked is opening, onboarding or not.
        assert!(landing_shows_progress(true, false, true));
        assert!(landing_shows_progress(false, true, true));
        // Resolved and idle: the landing offers to open a folder.
        assert!(!landing_shows_progress(true, false, false));
    }

    #[test]
    fn process_activation_reopens_only_when_the_last_window_is_gone() {
        assert!(activation_needs_window(0, true, false, false));
        assert!(activation_needs_window(0, false, true, false));
        assert!(activation_needs_window(0, false, false, true));
        assert!(!activation_needs_window(1, true, true, true));
        assert!(!activation_needs_window(0, false, false, false));
    }
    #[test]
    fn preview_reserves_the_rail_before_turn_metadata_arrives() {
        assert_eq!(preview_width(true, 0), 632.0);
        assert_eq!(preview_width(false, 1), 460.0);
        assert_eq!(preview_width(false, 2), 632.0);
    }
    #[test]
    fn project_reveal_applies_to_every_surface_without_a_task() {
        let project = backend_protocol::ProjectId::from_uuid(uuid::Uuid::from_u128(1));
        let task = backend_protocol::TaskId::from_uuid(uuid::Uuid::from_u128(2));
        assert_eq!(
            sidebar_project_to_reveal(None, Some(project)),
            Some(project)
        );
        assert_eq!(sidebar_project_to_reveal(Some(task), Some(project)), None);
    }

    #[test]
    fn workspace_folder_dialog_reply_opens_cancels_or_reports_failure() {
        use std::path::PathBuf;
        type Reply = Result<Result<Option<Vec<PathBuf>>, String>, ()>;
        let chosen: Reply = Ok(Ok(Some(vec![PathBuf::from("/repo"), PathBuf::from("/b")])));
        assert_eq!(
            workspace_folder_choice(chosen),
            WorkspaceFolderChoice::Open("/repo".into())
        );
        let dismissed: Reply = Ok(Ok(None));
        assert_eq!(
            workspace_folder_choice(dismissed),
            WorkspaceFolderChoice::Cancelled
        );
        let empty: Reply = Ok(Ok(Some(Vec::new())));
        assert_eq!(
            workspace_folder_choice(empty),
            WorkspaceFolderChoice::Cancelled
        );
        let dropped: Reply = Err(());
        assert_eq!(
            workspace_folder_choice(dropped),
            WorkspaceFolderChoice::Cancelled
        );
        let failed: Reply = Ok(Err("portal unavailable".into()));
        assert_eq!(
            workspace_folder_choice(failed),
            WorkspaceFolderChoice::Failed("portal unavailable".into())
        );
    }

    #[test]
    fn headers_accept_native_keyboard_clicks_and_standard_pointer_clicks() {
        for button in [gpui::KeyboardButton::Enter, gpui::KeyboardButton::Space] {
            let event = gpui::ClickEvent::Keyboard(gpui::KeyboardClickEvent {
                button,
                ..Default::default()
            });
            assert!(header_activates(&event));
        }
        assert!(header_activates(&gpui::ClickEvent::default()));
        let secondary = gpui::ClickEvent::Mouse(gpui::MouseClickEvent {
            down: gpui::MouseDownEvent {
                button: gpui::MouseButton::Right,
                ..Default::default()
            },
            up: gpui::MouseUpEvent {
                button: gpui::MouseButton::Right,
                ..Default::default()
            },
        });
        assert!(!header_activates(&secondary));
    }
    #[test]
    fn native_child_views_step_aside_for_modal_surfaces_and_tab_drags() {
        assert!(native_panes_covered(false, true));
        assert!(native_panes_covered(true, false));
        assert!(!native_panes_covered(false, false));
    }
    #[test]
    fn tooltip_and_palette_copy_follows_locale_and_state() {
        use ui_core::i18n::Locale;
        assert_eq!(
            Locale::En.original_text(dock_tooltip(true, true)),
            "Open sidebar"
        );
        assert_eq!(
            Locale::Ja.original_text(dock_tooltip(true, false)),
            "サイドバーを閉じる"
        );
        assert_eq!(
            Locale::Ja.original_text(palette_section_key(workspace::PaletteSectionId::Attention)),
            "要対応"
        );
        assert_eq!(palette_session_title("", "Untitled"), "Untitled");
        assert_eq!(palette_session_title("A session", "Untitled"), "A session");
    }

    #[test]
    fn only_the_sole_visible_pane_lifts_its_tabs_into_the_title_bar() {
        assert_eq!(
            tab_strip_placement(true, false),
            TabStripPlacement::TitleBar
        );
        assert_eq!(
            tab_strip_placement(false, true),
            TabStripPlacement::TitleBar
        );
        assert_eq!(tab_strip_placement(true, true), TabStripPlacement::TitleBar);
        assert_eq!(tab_strip_placement(false, false), TabStripPlacement::Card);
    }

    #[test]
    fn running_tabs_follow_session_identity_in_every_pane() {
        let task = backend_protocol::TaskId::from_uuid(uuid::Uuid::from_u128(42));
        let kind = workspace::TabKind::Session {
            task_id: Some(task),
            run_id: None,
        };
        assert!(session_tab_running(&kind, [task]));
        assert!(!session_tab_running(&kind, []));
        assert!(!session_tab_running(&workspace::TabKind::Settings, [task]));
        assert!(!session_tab_running(
            &workspace::TabKind::Session {
                task_id: None,
                run_id: None
            },
            [task]
        ));
    }

    #[test]
    fn tabless_composer_identity_survives_layout_restoration() {
        let pane = workspace::PaneId::new();
        assert_eq!(empty_pane_draft(pane).id, empty_pane_draft(pane).id);
        assert!(matches!(
            empty_pane_draft(pane).kind,
            workspace::TabKind::Session { task_id: None, .. }
        ));
    }

    #[test]
    fn native_title_tracks_the_project_and_active_resource() {
        assert_eq!(window_title(None, None), "Chro");
        assert_eq!(window_title(Some("repo"), None), "repo");
        assert_eq!(
            window_title(Some("repo"), Some("  session  ")),
            "repo | session"
        );
        assert_eq!(window_title(Some("repo"), Some("  ")), "repo");
    }

    #[test]
    fn split_preview_uses_the_nearest_physical_edge() {
        assert_eq!(
            split_drop_edge(400.0, 200.0, 25.0, 5.0),
            workspace::DropEdge::Top
        );
        assert_eq!(
            split_drop_edge(400.0, 200.0, 390.0, 180.0),
            workspace::DropEdge::Right
        );
        assert_eq!(
            split_drop_edge(400.0, 200.0, 200.0, 100.0),
            workspace::DropEdge::Center
        );
        assert_eq!(
            split_drop_region(workspace::DropEdge::Top),
            [0.0, 0.0, 1.0, 0.5]
        );
    }

    #[test]
    fn running_badge_is_hidden_without_work_and_caps_at_99() {
        assert_eq!(running_badge(true, 0), None);
        assert_eq!(running_badge(false, 3), None);
        assert_eq!(running_badge(true, 3).as_deref(), Some("3"));
        assert_eq!(running_badge(true, 100).as_deref(), Some("99+"));
    }

    #[test]
    fn both_primary_modifiers_open_the_workspace_commands() {
        assert!(primary_workspace_modifier(true, false));
        assert!(primary_workspace_modifier(false, true));
        assert!(!primary_workspace_modifier(false, false));
    }
}
