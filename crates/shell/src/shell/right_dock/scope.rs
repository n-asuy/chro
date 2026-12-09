use gpui::prelude::*;
use gpui::{div, px, AnyElement, Context, SharedString};
use ui_core::i18n::{Locale, TranslationKey as T};

use crate::palette as p;
use crate::shell::{ChroShell, GalleryGridLayout};

pub(in crate::shell) fn default_commit_message(now: chrono::DateTime<chrono::Local>) -> String {
    format!("backup: {}", now.format("%Y-%m-%d %H:%M:%S"))
}

pub(in crate::shell) fn review_scope_key(scope: backend_protocol::GitScope) -> String {
    match scope {
        backend_protocol::GitScope::Project(project_id) => format!("project-{project_id}"),
        backend_protocol::GitScope::Run(run_id) => format!("run-{run_id}"),
    }
}

pub(in crate::shell) fn diff_kind_status(
    kind: backend_protocol::DiffChangeKind,
) -> backend_protocol::FileChangeStatus {
    match kind {
        backend_protocol::DiffChangeKind::Added => backend_protocol::FileChangeStatus::Added,
        backend_protocol::DiffChangeKind::Deleted => backend_protocol::FileChangeStatus::Deleted,
        backend_protocol::DiffChangeKind::Modified => backend_protocol::FileChangeStatus::Modified,
        backend_protocol::DiffChangeKind::Renamed => backend_protocol::FileChangeStatus::Renamed,
        backend_protocol::DiffChangeKind::Copied => backend_protocol::FileChangeStatus::Copied,
        backend_protocol::DiffChangeKind::PermissionChange => {
            backend_protocol::FileChangeStatus::TypeChange
        }
    }
}

pub(in crate::shell) fn review_scope_toggle(
    scope: backend_protocol::GitScope,
    id: &'static str,
    label: &'static str,
    selected: bool,
    cx: &mut Context<ChroShell>,
) -> AnyElement {
    div()
        .id(SharedString::from(format!(
            "review-scope-{}-{id}",
            review_scope_key(scope)
        )))
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(4.0))
        .cursor_pointer()
        .text_size(px(10.5))
        .text_color(if selected { p::text() } else { p::muted() })
        .when(selected, |button| button.bg(p::card_bg()))
        .hover(|style| style.text_color(p::text()))
        .on_click(cx.listener(move |shell, _event, _window, cx| {
            shell.source_control_all_scopes.insert(scope, id == "all");
            cx.notify();
        }))
        .child(label)
        .into_any_element()
}

pub(in crate::shell) fn diff_mode_button(
    scope: backend_protocol::GitScope,
    split: bool,
    selected: bool,
    locale: Locale,
    cx: &mut Context<ChroShell>,
) -> AnyElement {
    let label = if split {
        locale.original_text(T::DiffViewerSplitMode)
    } else {
        locale.original_text(T::DiffViewerUnifiedMode)
    };
    div()
        .id(SharedString::from(format!(
            "diff-mode-{}-{}",
            review_scope_key(scope),
            label.to_lowercase()
        )))
        .px(px(7.0))
        .py(px(5.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .text_size(px(10.5))
        .text_color(if selected { p::text() } else { p::muted() })
        .when(selected, |button| button.bg(p::hover()))
        .hover(|style| style.bg(p::hover()).text_color(p::text()))
        .on_click(cx.listener(move |shell, _event, _window, cx| {
            if split {
                shell.unified_diff_scopes.remove(&scope);
            } else {
                shell.unified_diff_scopes.insert(scope);
            }
            if let Some(state) = shell.diff_list_states.borrow().get(&scope) {
                let count = state.item_count();
                state.splice(0..count, count);
            }
            cx.notify();
        }))
        .child(label)
        .into_any_element()
}

pub(in crate::shell) fn gallery_git_scope(
    scope: backend_protocol::WorkspaceScope,
) -> backend_protocol::GitScope {
    match scope {
        backend_protocol::WorkspaceScope::Project(project_id) => {
            backend_protocol::GitScope::Project(project_id)
        }
        backend_protocol::WorkspaceScope::Run(run_id) => backend_protocol::GitScope::Run(run_id),
    }
}

pub(in crate::shell) fn gallery_grid_layout(viewport_width: f32) -> GalleryGridLayout {
    const MIN_TILE: f32 = 160.0;
    const GAP: f32 = 12.0;
    if !viewport_width.is_finite() || viewport_width <= 0.0 {
        return GalleryGridLayout {
            columns: 1,
            tile_size: MIN_TILE,
            row_height: MIN_TILE + GAP,
        };
    }
    let columns = (((viewport_width + GAP) / (MIN_TILE + GAP)).floor() as usize).max(1);
    let tile_size =
        ((viewport_width - GAP * columns.saturating_sub(1) as f32) / columns as f32).max(1.0);
    GalleryGridLayout {
        columns,
        tile_size,
        row_height: tile_size + GAP,
    }
}
