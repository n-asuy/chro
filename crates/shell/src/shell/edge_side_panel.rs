//! One read-only synthetic tab beside the edge card; viewers belong to the shell.
use super::*;
use crate::open_target::{FileViewMode, OpenTarget, PanelKind, Probe};
use crate::panel_history::{PanelHistory, PanelTarget};
use crate::task_notifications::SessionReveal;
use server_contract::DiffScope;

/// What the card opened beside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SidePanelTarget {
    File {
        run: backend_protocol::RunId,
        /// Absolute path in the run's worktree.
        path: String,
        kind: PanelKind,
        line: Option<usize>,
        column: Option<usize>,
        /// The diff it shows when it changed.
        scope: DiffScope,
    },
    Changes {
        run: backend_protocol::RunId,
        scope: DiffScope,
    },
}

impl PanelTarget for SidePanelTarget {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::File { path: a, .. }, Self::File { path: b, .. }) => a == b,
            (Self::Changes { .. }, Self::Changes { .. }) => true,
            _ => false,
        }
    }
    fn at_line(&self) -> bool {
        matches!(self, Self::File { line: Some(_), .. })
    }
}

impl SidePanelTarget {
    fn run(&self) -> backend_protocol::RunId {
        match self {
            Self::File { run, .. } | Self::Changes { run, .. } => *run,
        }
    }
    fn scope(&self) -> DiffScope {
        match self {
            Self::File { scope, .. } | Self::Changes { scope, .. } => *scope,
        }
    }
    /// What "Open session" brings forward in the main window.
    fn reveal(&self) -> SessionReveal {
        match self {
            Self::File {
                run, path, line, ..
            } => SessionReveal::File {
                path: path.clone(),
                task_run_id: Some(*run),
                line: *line,
            },
            Self::Changes { .. } => SessionReveal::Changes,
        }
    }
}

/// Owned by the card's session; entries remember the view chosen for them.
pub(super) type SidePanelHistory = PanelHistory<TaskId, SidePanelTarget, FileViewMode>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanelChoice {
    View(FileViewMode),
    Scope(DiffScope),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanelPathError {
    ResourceUnavailable,
    WorkspaceUnavailable,
}

/// Both file links and change rows must surface a failed resolution.
fn resolve_panel_path<R>(
    resource: Option<R>,
    local_path: impl FnOnce(R) -> Option<PathBuf>,
) -> Result<PathBuf, PanelPathError> {
    let resource = resource.ok_or(PanelPathError::ResourceUnavailable)?;
    local_path(resource).ok_or(PanelPathError::WorkspaceUnavailable)
}

/// The heading of a file: its name, and the line it was asked at.
fn file_heading(path: &str, line: Option<usize>) -> String {
    let name = Path::new(path).file_name().map_or_else(
        || path.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    match line {
        Some(line) => format!("{name}:{line}"),
        None => name,
    }
}

/// A change the diff viewer can show: text on at least one side.
fn shows_as_diff(diff: &backend_protocol::Diff) -> bool {
    !diff.is_binary
        && !diff.content_omitted
        && (diff.old_content.is_some() || diff.new_content.is_some())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChangeBadge {
    New,
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ChangeRow {
    path: String,
    badge: Option<ChangeBadge>,
    /// A deleted file has nothing to open; without a worktree nothing does.
    openable: bool,
    additions: usize,
    deletions: usize,
}

/// The change list's rows in path order, and its totals.
fn change_rows(
    diffs: &[backend_protocol::WorkingDiffEntry],
    has_workspace: bool,
) -> (Vec<ChangeRow>, (usize, usize)) {
    let mut rows = diffs
        .iter()
        .map(|entry| {
            let badge = match entry.diff.change {
                backend_protocol::DiffChangeKind::Added => Some(ChangeBadge::New),
                backend_protocol::DiffChangeKind::Deleted => Some(ChangeBadge::Deleted),
                _ => None,
            };
            ChangeRow {
                path: entry.path.clone(),
                openable: has_workspace && badge != Some(ChangeBadge::Deleted),
                badge,
                additions: entry.diff.additions.unwrap_or(0),
                deletions: entry.diff.deletions.unwrap_or(0),
            }
        })
        .collect::<Vec<_>>();
    rows.sort_by(|a, b| a.path.cmp(&b.path));
    let totals = rows
        .iter()
        .fold((0, 0), |(a, d), row| (a + row.additions, d + row.deletions));
    (rows, totals)
}

/// Height of one change row, the gap below it included. Every row is the
/// same height so the list renders only the rows in view.
const CHANGE_ROW_HEIGHT: f32 = 40.0;

/// A change list as the panel shows it: the rows derived from one revision
/// of the run's diffs, and where the list is scrolled.
struct EdgeChangeList {
    key: (backend_protocol::RunId, DiffScope),
    /// The revision the rows come from, held so identity stays meaningful.
    diffs: Arc<Vec<backend_protocol::WorkingDiffEntry>>,
    has_workspace: bool,
    rows: Rc<[ChangeRow]>,
    totals: (usize, usize),
    scroll: gpui::UniformListScrollHandle,
}

/// The list for `diffs`, derived again only when the revision, the run, the
/// scope or the worktree's presence changed. A new revision of the same
/// list keeps its scroll position; another list starts at the top.
fn edge_change_list<'a>(
    slot: &'a mut Option<EdgeChangeList>,
    key: (backend_protocol::RunId, DiffScope),
    diffs: &Arc<Vec<backend_protocol::WorkingDiffEntry>>,
    has_workspace: bool,
) -> &'a EdgeChangeList {
    let fresh = slot.as_ref().is_some_and(|list| {
        list.key == key && Arc::ptr_eq(&list.diffs, diffs) && list.has_workspace == has_workspace
    });
    if !fresh {
        let scroll = slot
            .take()
            .filter(|list| list.key == key)
            .map(|list| list.scroll)
            .unwrap_or_default();
        let (rows, totals) = change_rows(diffs, has_workspace);
        *slot = Some(EdgeChangeList {
            key,
            diffs: diffs.clone(),
            has_workspace,
            rows: rows.into(),
            totals,
            scroll,
        });
    }
    slot.as_ref().expect("derived above")
}

fn mode_label(mode: FileViewMode, kind: PanelKind) -> T {
    match mode {
        FileViewMode::Preview => T::FilePreviewTitle,
        FileViewMode::Table => T::EdgePanelTable,
        FileViewMode::Diff => T::DiffViewerTitle,
        FileViewMode::Source if matches!(kind, PanelKind::Code | PanelKind::Text) => {
            T::FileViewFile
        }
        FileViewMode::Source => T::FilePropertySource,
    }
}

/// How a file the panel could not read was handed to its own app.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Handoff {
    Opened { reason: String },
    Failed { reason: String, error: String },
}

/// Files the panel could not read. Each goes to its own app once; its
/// entry stays in the panel, which shows a notice in the viewer's place.
#[derive(Default)]
struct ExternalHandoffs(HashMap<String, Handoff>);

impl ExternalHandoffs {
    /// Records the hand-off of `path` as opened; `true` only the first time,
    /// for the caller to open it once.
    fn begin(&mut self, path: &str, reason: &str) -> bool {
        match self.0.entry(path.to_owned()) {
            std::collections::hash_map::Entry::Occupied(_) => false,
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(Handoff::Opened {
                    reason: reason.to_owned(),
                });
                true
            }
        }
    }
    /// The app did not open `path`; the notice keeps both reasons.
    fn fail(&mut self, path: &str, error: String) {
        if let Some(handoff) = self.0.get_mut(path) {
            let reason = match handoff {
                Handoff::Opened { reason } | Handoff::Failed { reason, .. } => reason.clone(),
            };
            *handoff = Handoff::Failed { reason, error };
        }
    }
    fn get(&self, path: &str) -> Option<&Handoff> {
        self.0.get(path)
    }
    fn clear(&mut self) {
        self.0.clear();
    }
}

#[derive(Default)]
pub(super) struct EdgeSidePanel {
    /// `None` while closed: closing forgets the history.
    pub history: Option<SidePanelHistory>,
    pub tab: Option<Tab>,
    /// The view the shown file resolved to at the last render.
    pub rendered_mode: Option<FileViewMode>,
    pub notice: Option<String>,
    handoffs: ExternalHandoffs,
    request: u64,
    docked_open: Option<bool>,
    changes: Option<EdgeChangeList>,
}

impl EdgeSidePanel {
    pub(super) fn is_open(&self) -> bool {
        self.history.is_some()
    }
    pub(super) fn current(&self) -> Option<&SidePanelTarget> {
        self.history.as_ref().map(|history| &history.entry().target)
    }
}

impl ChroShell {
    pub(super) fn dock_edge_panel_frame(
        &mut self,
        window: &Window,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let card_shown = matches!(
            self.edge.panel,
            crate::edge::model::Panel::Session(_)
                | crate::edge::model::Panel::Unread
                | crate::edge::model::Panel::NewSession(_)
        );
        // The panel lives beside its session's card: folding, leaving the
        // card or paging to another session forgets it.
        let card = self.edge_card_session().filter(|_| card_shown);
        let was_open = self.session_cards.side_panel.is_open();
        SidePanelHistory::keep_beside(&mut self.session_cards.side_panel.history, card.as_ref());
        if was_open && !self.session_cards.side_panel.is_open() {
            self.reset_edge_side_panel(cx);
        }
        let panel_open = self.session_cards.side_panel.is_open();
        if force || self.session_cards.side_panel.docked_open != Some(panel_open) {
            self.edge_platform()
                .dock(window, self.edge.prefs.side, false, panel_open);
            self.session_cards.side_panel.docked_open = Some(panel_open);
        }
    }

    pub(super) fn sync_edge_panel_native_views(&self) {
        let shown = self
            .session_cards
            .side_panel
            .current()
            .and_then(|target| match target {
                SidePanelTarget::File {
                    run, path, kind, ..
                } if self.session_cards.side_panel.handoffs.get(path).is_none() => self
                    .file_resource(path, Some(*run))
                    .map(|resource| (resource, *kind)),
                _ => None,
            });
        let mode = self.session_cards.side_panel.rendered_mode;
        for (resource, view) in self.file_native_views.borrow().iter() {
            let visible = shown.as_ref().is_some_and(|(shown, kind)| {
                shown == resource
                    && (matches!(kind, PanelKind::Pdf | PanelKind::Media)
                        || (*kind == PanelKind::Html && mode == Some(FileViewMode::Preview)))
            });
            if !visible {
                view.hide();
            }
        }
        for (resource, session) in &self.file_codemirror_sessions {
            let visible = shown.as_ref().is_some_and(|(shown, kind)| {
                shown == resource
                    && (mode == Some(FileViewMode::Source)
                        || (matches!(kind, PanelKind::Table { xlsx: false })
                            && mode == Some(FileViewMode::Table)))
            });
            if !visible {
                session.native_view.hide();
                session.frontmatter_native_view.hide();
            }
        }
    }
    /// The panel's file, shown in a viewer that cannot read it, goes to its
    /// own app. The diff view reads it through the diff instead.
    pub(super) fn edge_panel_file_failed(
        &mut self,
        resource: &FileResourceKey,
        error: &str,
        cx: &mut Context<Self>,
    ) {
        if self.session_cards.side_panel.rendered_mode == Some(FileViewMode::Diff) {
            return;
        }
        let Some(SidePanelTarget::File { run, path, .. }) =
            self.session_cards.side_panel.current().cloned()
        else {
            return;
        };
        if self.file_resource(&path, Some(run)).as_ref() != Some(resource) {
            return;
        }
        self.edge_hand_off(&path, error, cx);
        cx.notify();
    }

    /// The image the panel shows already failed to load.
    fn check_edge_panel_image(&mut self, cx: &mut Context<Self>) {
        let Some(SidePanelTarget::File { run, path, .. }) =
            self.session_cards.side_panel.current().cloned()
        else {
            return;
        };
        let Some(resource) = self.file_resource(&path, Some(run)) else {
            return;
        };
        if let Some(FileImageState::Failed { error, .. }) =
            self.file_image_states.get(&resource).cloned()
        {
            self.edge_panel_file_failed(&resource, &error, cx);
        }
    }
    /// The session the edge card shows, typed like the runs that own targets.
    fn edge_card_session(&self) -> Option<TaskId> {
        self.edge_current_task().and_then(|id| id.parse().ok())
    }
    /// Close the panel and forget what it showed.
    pub(super) fn close_edge_side_panel(&mut self, cx: &mut Context<Self>) -> bool {
        let closed = self.session_cards.side_panel.history.take().is_some();
        self.session_cards.side_panel.handoffs.clear();
        if closed {
            self.session_cards.side_panel.request += 1;
            self.api.set_panel_diff_scope(None);
            self.release_unused_documents(cx);
            cx.notify();
        }
        closed
    }
    pub(super) fn reset_edge_side_panel(&mut self, cx: &mut Context<Self>) {
        self.session_cards.side_panel.history = None;
        self.session_cards.side_panel.handoffs.clear();
        self.session_cards.side_panel.request += 1;
        self.session_cards.side_panel.notice = None;
        self.api.set_panel_diff_scope(None);
        self.release_unused_documents(cx);
    }
    /// A file or folder named in the card's conversation.
    pub(super) fn edge_open_file(
        &mut self,
        input: String,
        run: Option<backend_protocol::RunId>,
        cx: &mut Context<Self>,
    ) {
        self.edge_open_file_in_scope(input, run, DiffScope::Session, cx);
    }
    /// A link followed inside the panel's native editor keeps the shown
    /// file's diff scope.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn edge_follow_panel_link(
        &mut self,
        input: String,
        run: Option<backend_protocol::RunId>,
        cx: &mut Context<Self>,
    ) {
        let scope = self
            .session_cards
            .side_panel
            .current()
            .map_or(DiffScope::Session, SidePanelTarget::scope);
        self.edge_open_file_in_scope(input, run, scope, cx);
    }
    fn edge_open_file_in_scope(
        &mut self,
        input: String,
        run: Option<backend_protocol::RunId>,
        scope: DiffScope,
        cx: &mut Context<Self>,
    ) {
        let run = run.or_else(|| {
            self.session_cards
                .active_card
                .and_then(|id| self.selected_run_id_for_tab(id, cx))
        });
        let Some(run) = run else {
            self.session_cards.side_panel.notice =
                Some(self.text(T::EdgePanelWorkspaceUnavailable).into());
            cx.notify();
            return;
        };
        let (path, line, column) = crate::open_target::position(input.trim());
        let absolute = match resolve_panel_path(self.file_resource(path, Some(run)), |resource| {
            self.local_file_resource_path(&resource, cx)
        }) {
            Ok(path) => path,
            Err(error) => {
                self.edge_panel_path_notice(error, cx);
                return;
            }
        };
        self.session_cards.side_panel.request += 1;
        let request = self.session_cards.side_panel.request;
        let absolute = absolute.to_string_lossy().into_owned();
        // The backend says whether the target is a folder and where it really
        // is; a file whose type its name does not tell is read from the start.
        let task = self.run_by_id(run, cx).map(|run| run.task_id);
        let backend = self.backend();
        let host = self.host.clone();
        cx.spawn(async move |shell, cx| {
            let probe = match (task, backend) {
                (Some(task), Some(backend)) => backend
                    .probe_workspace_paths(
                        backend_protocol::PathProbeScope::Task(task),
                        vec![absolute.clone()],
                    )
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|probes| {
                        probes
                            .results
                            .into_iter()
                            .next()
                            .ok_or_else(|| "the path could not be checked".to_owned())
                    }),
                _ => Err("The local server is not connected.".to_owned()),
            };
            let directory = probe
                .as_ref()
                .is_ok_and(|probe| probe.kind.as_deref() == Some("directory"));
            let path = probe
                .as_ref()
                .ok()
                .and_then(|probe| probe.absolute_path.clone())
                .unwrap_or_else(|| absolute.clone());
            let missing = match &probe {
                Ok(probe) if !probe.exists => Some("No such file or directory".to_owned()),
                Ok(_) => None,
                Err(error) => Some(error.clone()),
            };
            let probe_head =
                missing.is_none() && !directory && crate::open_target::needs_text_probe(&path);
            let head = if probe_head {
                let read = crate::services::backend::resource_path(|origin| {
                    backend_protocol::client::workspace_binary_file_url(origin, &path)
                })
                .map(|bytes_path| host.asset(bytes_path));
                match read {
                    Some(read) => match read.await {
                        Ok(response) if (200..300).contains(&response.status) => {
                            let mut bytes = response.body;
                            bytes.truncate(8192);
                            Ok(bytes)
                        }
                        Ok(response) => Err(format!("file read status {}", response.status)),
                        Err(error) => Err(error.to_string()),
                    },
                    None => Err("the file path is invalid".to_owned()),
                }
            } else {
                Ok(Vec::new())
            };
            let target = crate::open_target::classify(
                &path,
                Probe {
                    directory,
                    head: head.as_ref().ok().filter(|_| probe_head).map(Vec::as_slice),
                },
            );
            // A large file is not a failure: the panel shows its beginning.
            let failure = missing.or_else(|| head.err());
            let result = (target, failure, path);
            let _ = shell.update(cx, |shell, cx| {
                if shell.session_cards.side_panel.request != request {
                    return;
                }
                let (target, failure, path) = result;
                if let OpenTarget::Folder(path) = target {
                    shell.open_in_application(
                        path,
                        crate::open_in::OpenInAppId::FileManager,
                        |shell, error, cx| {
                            shell.session_cards.side_panel.notice = Some(error);
                            cx.notify();
                        },
                        cx,
                    );
                } else if let Some(error) = failure {
                    match crate::open_target::panel_kind_for_name(&path) {
                        // Unreadable: it still opens beside the card, where
                        // the notice says it went to its own app.
                        Some(kind) => {
                            shell.edge_hand_off(&path, &error, cx);
                            shell.open_edge_panel_target(
                                SidePanelTarget::File {
                                    run,
                                    path,
                                    kind,
                                    line,
                                    column,
                                    scope,
                                },
                                cx,
                            );
                        }
                        None => shell.edge_file_fallback(&path, &error, cx),
                    }
                } else {
                    match target {
                        OpenTarget::Panel { path, kind, .. } => shell.open_edge_panel_target(
                            SidePanelTarget::File {
                                run,
                                path,
                                kind,
                                line,
                                column,
                                scope,
                            },
                            cx,
                        ),
                        OpenTarget::DefaultApp(path) => shell.edge_open_with_system(&path, cx),
                        OpenTarget::Browser(url) => {
                            if let Err(error) = crate::external_navigation::open(cx, &url) {
                                shell.session_cards.side_panel.notice = Some(error);
                            }
                        }
                        _ => {}
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn edge_panel_path_notice(&mut self, error: PanelPathError, cx: &mut Context<Self>) {
        let key = match error {
            PanelPathError::ResourceUnavailable => T::EdgePanelResourceUnavailable,
            PanelPathError::WorkspaceUnavailable => T::EdgePanelWorkspaceUnavailable,
        };
        self.session_cards.side_panel.notice = Some(self.text(key).into());
        cx.notify();
    }
    fn edge_open_with_system(&mut self, path: &str, cx: &mut Context<Self>) {
        self.open_with_default_application(
            path.to_owned(),
            |shell, error, cx| {
                shell.session_cards.side_panel.notice = Some(error);
                cx.notify();
            },
            cx,
        );
    }
    /// Hand a file the panel cannot read to its own app, once.
    fn edge_hand_off(&mut self, path: &str, reason: &str, cx: &mut Context<Self>) {
        if !self.session_cards.side_panel.handoffs.begin(path, reason) {
            return;
        }
        let failed_path = path.to_owned();
        self.open_with_default_application(
            path.to_owned(),
            move |shell, error, cx| {
                shell
                    .session_cards
                    .side_panel
                    .handoffs
                    .fail(&failed_path, error);
                cx.notify();
            },
            cx,
        );
    }
    fn handoff_notice(&self, handoff: &Handoff) -> String {
        match handoff {
            Handoff::Opened { reason } => {
                self.text_with(T::EdgePanelFallbackOpened, &[("reason", reason)])
            }
            Handoff::Failed { reason, error } => self.text_with(
                T::EdgePanelFallbackFailed,
                &[("reason", reason), ("error", error)],
            ),
        }
    }
    /// A format with no viewer at all: its app, with a notice over the card.
    fn edge_file_fallback(&mut self, path: &str, reason: &str, cx: &mut Context<Self>) {
        self.session_cards.side_panel.notice =
            Some(self.text_with(T::EdgePanelFallbackOpened, &[("reason", reason)]));
        let reason = reason.to_owned();
        self.open_with_default_application(
            path.to_owned(),
            move |shell, error, cx| {
                shell.session_cards.side_panel.notice = Some(shell.text_with(
                    T::EdgePanelFallbackFailed,
                    &[("reason", &reason), ("error", &error)],
                ));
                cx.notify();
            },
            cx,
        );
    }
    /// The card's change chip: the session's changes beside the card.
    pub(super) fn open_edge_changes(
        &mut self,
        run: backend_protocol::RunId,
        cx: &mut Context<Self>,
    ) {
        self.open_edge_panel_target(
            SidePanelTarget::Changes {
                run,
                scope: DiffScope::Session,
            },
            cx,
        );
    }
    /// A row of the change list: the file's diff, in the list's scope.
    fn open_edge_diff_file(
        &mut self,
        run: backend_protocol::RunId,
        path: String,
        scope: DiffScope,
        cx: &mut Context<Self>,
    ) {
        let absolute = match resolve_panel_path(self.file_resource(&path, Some(run)), |resource| {
            self.local_file_resource_path(&resource, cx)
        }) {
            Ok(path) => path,
            Err(error) => {
                self.edge_panel_path_notice(error, cx);
                return;
            }
        };
        let absolute = absolute.to_string_lossy().into_owned();
        let Some(kind) = crate::open_target::panel_kind_for_name(&path) else {
            self.edge_open_with_system(&absolute, cx);
            cx.notify();
            return;
        };
        self.open_edge_panel_target(
            SidePanelTarget::File {
                run,
                path: absolute,
                kind,
                line: None,
                column: None,
                scope,
            },
            cx,
        );
        // From the list of changes, the change is what was asked for.
        if let Some(history) = self.session_cards.side_panel.history.as_mut() {
            history.entry_mut().mode = Some(FileViewMode::Diff);
        }
    }
    fn open_edge_panel_target(&mut self, target: SidePanelTarget, cx: &mut Context<Self>) {
        let card = self.edge_card_session();
        // The session whose run the target reads through; the card's own
        // while that run is not loaded.
        let Some(owner) = self
            .run_by_id(target.run(), cx)
            .map(|run| run.task_id)
            .or(card)
        else {
            return;
        };
        let side_panel = &mut self.session_cards.side_panel;
        if !SidePanelHistory::open_beside(&mut side_panel.history, card.as_ref(), owner, target) {
            return;
        }
        side_panel.request += 1;
        side_panel.notice = None;
        self.sync_edge_panel_tab(cx);
    }
    /// Change the shown entry in place: its view, or the list's scope.
    fn update_edge_panel_entry(
        &mut self,
        update: impl FnOnce(&mut crate::panel_history::PanelEntry<SidePanelTarget, FileViewMode>),
        cx: &mut Context<Self>,
    ) {
        let Some(history) = self.session_cards.side_panel.history.as_mut() else {
            return;
        };
        update(history.entry_mut());
        self.sync_edge_panel_tab(cx);
    }
    fn sync_edge_panel_tab(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.session_cards.side_panel.current().cloned() else {
            return;
        };
        self.check_edge_panel_image(cx);
        self.api
            .set_panel_diff_scope(Some((target.run(), target.scope())));
        let kind = match target {
            SidePanelTarget::File {
                run,
                path,
                line,
                column,
                ..
            } => {
                if let Some(resource) = self.file_resource(&path, Some(run)) {
                    if !is_direct_binary_view_path(&path) && !editor_view::is_xlsx_path(&path) {
                        self.api.request_file_document(resource.clone(), false);
                    }
                    if let Some(line) = line {
                        self.file_reveal_lines
                            .borrow_mut()
                            .insert(resource.clone(), line);
                        if let Some(column) = column {
                            self.file_reveal_columns
                                .borrow_mut()
                                .insert(resource, column);
                        } else {
                            self.file_reveal_columns.borrow_mut().remove(&resource);
                        }
                    }
                }
                TabKind::File {
                    path,
                    task_run_id: Some(run),
                }
            }
            SidePanelTarget::Changes { run, .. } => TabKind::Diff { run_id: run },
        };
        if let Some(tab) = self.session_cards.side_panel.tab.as_mut() {
            tab.kind = kind;
        } else {
            self.session_cards.side_panel.tab = Some(Tab::new(kind));
        }
        self.release_unused_documents(cx);
        self.ensure_open_file_documents(cx);
        self.ensure_workbooks(cx);
        self.ensure_open_file_images(cx);
        cx.notify();
    }
    fn edge_panel_history_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(history) = self.session_cards.side_panel.history.as_mut() else {
            return;
        };
        if if forward {
            history.forward()
        } else {
            history.back()
        } {
            self.session_cards.side_panel.request += 1;
            self.sync_edge_panel_tab(cx);
        }
    }
    pub(super) fn edge_panel_file_is_open(
        &self,
        path: &str,
        run: Option<backend_protocol::RunId>,
        cx: &App,
    ) -> bool {
        let Some(SidePanelTarget::File {
            run: shown_run,
            path: shown,
            ..
        }) = self.session_cards.side_panel.current()
        else {
            return false;
        };
        if run != Some(*shown_run) {
            return false;
        }
        let (path, _, _) = crate::open_target::position(path);
        self.file_resource(path, run)
            .and_then(|r| self.local_file_resource_path(&r, cx))
            .is_some_and(|path| {
                normalize_execution_path(&path.to_string_lossy()) == normalize_execution_path(shown)
            })
    }
    pub(super) fn edge_panel_changes_open(&self, run: backend_protocol::RunId) -> bool {
        matches!(
            self.session_cards.side_panel.current(),
            Some(SidePanelTarget::Changes { run: shown, .. }) if *shown == run
        )
    }
    fn edge_panel_button(
        &self,
        id: &'static str,
        glyph: &str,
        label: &str,
        enabled: bool,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(id)
            .size(px(26.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.0))
            .opacity(if enabled { 1.0 } else { 0.35 })
            .cursor_pointer()
            .hover(|s| s.bg(p::hover()))
            .tooltip_text(cx, label.to_owned(), ui_core::MOTION.tooltip_dense_delay)
            .on_click(cx.listener(move |shell, _, _, cx| {
                if enabled {
                    action(shell, cx)
                }
            }))
            .child(icon(glyph, 14.0, p::muted()))
            .into_any_element()
    }
    fn edge_panel_notice(&self, text: impl Into<SharedString>) -> AnyElement {
        div()
            .p(px(14.0))
            .text_size(px(12.5))
            .text_color(p::muted())
            .child(text.into())
            .into_any_element()
    }
    /// The relative path of a file in its run's worktree, as the diff names it.
    fn edge_panel_worktree_path(
        &self,
        run: backend_protocol::RunId,
        path: &str,
        cx: &App,
    ) -> Option<String> {
        self.run_by_id(run, cx)
            .and_then(|r| r.workspace_path.as_deref())
            .and_then(|root| relative_to_workspace_root(path, root))
    }
    fn render_edge_changes(
        &mut self,
        run: backend_protocol::RunId,
        scope: DiffScope,
        cx: &mut Context<Self>,
    ) -> (String, String, AnyElement) {
        let diffs = self.api.panel_diffs(run, scope);
        let title = self.text_with(
            T::EdgePanelChangedFiles,
            &[(
                "count",
                &diffs.as_ref().map_or(0, |diffs| diffs.len()).to_string(),
            )],
        );
        let subtitle = match scope {
            DiffScope::Session => self.text(T::EdgePanelSessionDescription).to_owned(),
            DiffScope::Branch => {
                let branch = self
                    .edge_current_task()
                    .and_then(|id| id.parse().ok())
                    .and_then(|id| self.sessions.read(cx).display_task(id))
                    .and_then(|task| task.branch)
                    .unwrap_or_default();
                let target = self
                    .run_by_id(run, cx)
                    .and_then(|run| run.target_branch.clone())
                    .unwrap_or_default();
                self.text_with(
                    T::EdgePanelBranchDescription,
                    &[("branch", &branch), ("target", &target)],
                )
            }
        };
        let body = match diffs {
            // Nothing while the list loads.
            None => match self.api.panel_diff_error(run, scope) {
                Some(error) => self.edge_panel_notice(error),
                None => div().into_any_element(),
            },
            Some(diffs) if diffs.is_empty() => {
                self.edge_panel_notice(self.text(T::EdgePanelNoChanges))
            }
            Some(diffs) => {
                let has_workspace = self
                    .run_by_id(run, cx)
                    .is_some_and(|r| r.workspace_path.is_some());
                let list = edge_change_list(
                    &mut self.session_cards.side_panel.changes,
                    (run, scope),
                    &diffs,
                    has_workspace,
                );
                let (rows, scroll) = (list.rows.clone(), list.scroll.clone());
                let (added, deleted) = crate::session_card::diff_stat_labels(list.totals);
                let scrollbar = scroll.0.borrow().base_handle.clone();
                let shell = cx.weak_entity();
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_none()
                            .px(px(14.0))
                            // The list's padding plus the header's own.
                            .pt(px(22.0))
                            .pb(px(12.0))
                            .flex()
                            .gap(px(6.0))
                            .child(div().text_color(p::added()).child(added))
                            .child(div().text_color(p::deleted()).child(deleted)),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .child(
                                gpui::uniform_list(
                                    "edge-change-list",
                                    rows.len(),
                                    move |range, _window, cx| {
                                        shell
                                            .update(cx, |shell, cx| {
                                                rows[range]
                                                    .iter()
                                                    .map(|row| {
                                                        shell.edge_change_row(run, scope, row, cx)
                                                    })
                                                    .collect::<Vec<_>>()
                                            })
                                            .unwrap_or_else(|_| Vec::new())
                                    },
                                )
                                .track_scroll(&scroll)
                                .size_full()
                                .px(px(14.0))
                                .pb(px(14.0)),
                            )
                            .child(
                                super::render::scroll_handle_scrollbar(
                                    "edge-change-list-scrollbar",
                                    scrollbar,
                                )
                                .auto_hide(Duration::from_millis(600)),
                            ),
                    )
                    .into_any_element()
            }
        };
        (title, subtitle, body)
    }
    /// One row of the change list; only rows in view are built.
    fn edge_change_row(
        &self,
        run: backend_protocol::RunId,
        scope: DiffScope,
        row: &ChangeRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let path = row.path.clone();
        let (added, deleted) =
            crate::session_card::diff_stat_labels((row.additions, row.deletions));
        let badge = row.badge.map(|badge| {
            div()
                .flex_none()
                .px(px(5.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(p::card_border())
                .text_size(px(10.5))
                .text_color(p::muted())
                .child(self.text(match badge {
                    ChangeBadge::New => T::EdgePanelNewFile,
                    ChangeBadge::Deleted => T::EdgePanelDeletedFile,
                }))
        });
        let openable = row.openable;
        div()
            .h(px(CHANGE_ROW_HEIGHT))
            .pb(px(4.0))
            .child(
                div()
                    .id(SharedString::from(format!("edge-change-{path}")))
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(6.0))
                    .rounded(px(5.0))
                    .when(openable, |row| {
                        row.cursor_pointer()
                            .hover(|s| s.bg(p::hover()))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.open_edge_diff_file(run, path.clone(), scope, cx);
                            }))
                    })
                    .when(!openable, |row| row.opacity(0.55))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(p::MONO_FONT)
                            .child(row.path.clone()),
                    )
                    .children(badge)
                    .child(div().text_color(p::added()).child(added))
                    .child(div().text_color(p::deleted()).child(deleted)),
            )
            .into_any_element()
    }
    fn render_edge_file_diff(
        &mut self,
        run: backend_protocol::RunId,
        diff: Option<backend_protocol::WorkingDiffEntry>,
        loading: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match diff {
            Some(diff) if shows_as_diff(&diff.diff) => {
                let scope = backend_protocol::GitScope::Run(run);
                self.expanded_diff_files.insert((scope, diff.path.clone()));
                self.review_diff_card(scope, 0, diff, true, cx)
            }
            _ if loading => div().into_any_element(),
            _ => self.edge_panel_notice(self.text(T::EdgePanelDiffUnavailable)),
        }
    }
    pub(super) fn render_edge_side_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(history) = self.session_cards.side_panel.history.as_ref() else {
            return div().into_any_element();
        };
        let entry = history.entry().clone();
        let (can_back, can_forward) = (history.can_go_back(), history.can_go_forward());
        self.session_cards.side_panel.rendered_mode = None;
        let (title, subtitle, choices, selected, body) = match &entry.target {
            SidePanelTarget::Changes { run, scope } => {
                let (title, subtitle, body) = self.render_edge_changes(*run, *scope, cx);
                (
                    title,
                    subtitle,
                    vec![
                        (T::NavSession, PanelChoice::Scope(DiffScope::Session)),
                        (
                            T::EdgePanelBranchScope,
                            PanelChoice::Scope(DiffScope::Branch),
                        ),
                    ],
                    PanelChoice::Scope(*scope),
                    body,
                )
            }
            SidePanelTarget::File {
                run,
                path,
                kind,
                line,
                scope,
                ..
            } => {
                let resource = self.file_resource(path, Some(*run));
                let relative = self.edge_panel_worktree_path(*run, path, cx);
                let diffs = self.api.panel_diffs(*run, *scope);
                let loading = relative.is_some() && diffs.is_none();
                let diff = relative.as_ref().and_then(|relative| {
                    diffs
                        .iter()
                        .flat_map(|diffs| diffs.iter())
                        .find(|entry| &entry.path == relative)
                        .cloned()
                });
                let modes =
                    crate::open_target::file_view_modes(*kind, diff.is_some(), line.is_some());
                let mode = crate::open_target::current_mode(&modes, entry.mode);
                self.session_cards.side_panel.rendered_mode = Some(mode);
                if mode != FileViewMode::Diff {
                    let state = resource
                        .as_ref()
                        .and_then(|r| self.documents.read(cx).get(r));
                    let failure = match state {
                        Some(FileDocumentState::Failed(error)) => Some(error.clone()),
                        _ => None,
                    }
                    .or_else(|| {
                        resource.as_ref().and_then(|r| {
                            self.file_views
                                .workbooks
                                .get(r)
                                .and_then(|r| r.as_ref().err().cloned())
                        })
                    });
                    if let Some(error) = failure {
                        self.edge_hand_off(path, &error, cx);
                    }
                }
                let handoff = self.session_cards.side_panel.handoffs.get(path).cloned();
                let body = if let Some(handoff) = handoff {
                    // The file went to its own app; its entry stays.
                    self.session_cards.side_panel.rendered_mode = None;
                    self.edge_panel_notice(self.handoff_notice(&handoff))
                } else if mode == FileViewMode::Diff {
                    self.render_edge_file_diff(*run, diff, loading, cx)
                } else {
                    if let Some(resource) = resource.as_ref() {
                        if mode == FileViewMode::Source {
                            self.file_views.frontmatter_source.insert(resource.clone());
                            self.file_editor_preview.remove(resource);
                        } else {
                            self.file_views.frontmatter_source.remove(resource);
                            if *kind == PanelKind::Html {
                                self.file_editor_preview.insert(resource.clone());
                            }
                        }
                    }
                    let tab_id = self
                        .session_cards
                        .side_panel
                        .tab
                        .as_ref()
                        .expect("panel tab prepared")
                        .id;
                    // A large file shows its beginning under the shared
                    // viewer's truncation banner.
                    self.file_content_with_options(
                        tab_id,
                        path,
                        Some(*run),
                        super::file::FileViewOptions {
                            show_path_bar: false,
                        },
                        cx,
                    )
                };
                (
                    file_heading(path, *line),
                    relative.unwrap_or_else(|| path.clone()),
                    modes
                        .iter()
                        .map(|mode| (mode_label(*mode, *kind), PanelChoice::View(*mode)))
                        .collect(),
                    PanelChoice::View(mode),
                    body,
                )
            }
        };
        let mut header = div()
            .h(px(54.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(10.0))
            .border_b_1()
            .border_color(p::card_border())
            .child(self.edge_panel_button(
                "edge-panel-back",
                "arrow-left",
                self.text(T::NavigateBack),
                can_back,
                |s, cx| s.edge_panel_history_step(false, cx),
                cx,
            ))
            .child(self.edge_panel_button(
                "edge-panel-forward",
                "arrow-right",
                self.text(T::NavigateForward),
                can_forward,
                |s, cx| s.edge_panel_history_step(true, cx),
                cx,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(10.0))
                            .text_color(p::muted())
                            .child(subtitle),
                    ),
            );
        // A single view needs no switch.
        if choices.len() > 1 {
            for (index, (label, choice)) in choices.into_iter().enumerate() {
                header = header.child(
                    div()
                        .id(SharedString::from(format!("edge-panel-choice-{index}")))
                        .h(px(27.0))
                        .px(px(7.0))
                        .flex()
                        .items_center()
                        .rounded(px(5.0))
                        .bg(if choice == selected {
                            p::hover()
                        } else {
                            p::card_bg()
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.update_edge_panel_entry(
                                |entry| match (choice, &mut entry.target) {
                                    (
                                        PanelChoice::Scope(scope),
                                        SidePanelTarget::Changes { scope: shown, .. },
                                    ) => *shown = scope,
                                    (PanelChoice::View(mode), _) => entry.mode = Some(mode),
                                    _ => {}
                                },
                                cx,
                            );
                        }))
                        .child(self.text(label)),
                );
            }
        }
        let reveal = entry.target.reveal();
        header = header
            .child(self.session_open_button(
                "edge-panel-open-session",
                move |s, _, _, cx| s.edge_open_panel_in_main(reveal.clone(), cx),
                cx,
            ))
            .child(self.edge_panel_button(
                "edge-panel-close",
                "x",
                self.text(T::EdgePanelClose),
                true,
                |s, cx| {
                    s.close_edge_side_panel(cx);
                },
                cx,
            ));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .document_child(body),
            )
            .into_any_element()
    }
    /// "Open session": the main window, on the shown file or the Git panel.
    fn edge_open_panel_in_main(&mut self, reveal: SessionReveal, cx: &mut Context<Self>) {
        let Some(task) = self
            .edge_current_task()
            .and_then(|id| id.parse().ok())
            .and_then(|id| self.sessions.read(cx).display_task(id))
        else {
            return;
        };
        self.show_in_main_window(
            ShellRoute::Session(SessionNotificationTarget {
                project_id: task.project_id.to_string(),
                task_id: task.id.to_string(),
                reveal: Some(reveal),
            }),
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: u128) -> TaskId {
        TaskId::from_uuid(uuid::Uuid::from_u128(id))
    }
    fn run() -> backend_protocol::RunId {
        backend_protocol::RunId::from_uuid(uuid::Uuid::from_u128(7))
    }
    fn file(path: &str, line: Option<usize>, scope: DiffScope) -> SidePanelTarget {
        SidePanelTarget::File {
            run: run(),
            path: path.into(),
            kind: PanelKind::Code,
            line,
            column: None,
            scope,
        }
    }
    fn entry(
        path: &str,
        change: backend_protocol::DiffChangeKind,
        a: usize,
        d: usize,
    ) -> backend_protocol::WorkingDiffEntry {
        backend_protocol::WorkingDiffEntry {
            path: path.into(),
            diff: backend_protocol::Diff {
                change,
                old_path: None,
                new_path: None,
                old_content: Some("old".into()),
                new_content: Some("new".into()),
                content_omitted: false,
                additions: Some(a),
                deletions: Some(d),
                is_binary: false,
                content_signature: None,
            },
        }
    }

    #[test]
    fn a_file_is_the_same_target_at_any_line_or_scope_and_the_list_at_any_scope() {
        let a = file("/w/a.ts", None, DiffScope::Session);
        assert!(a.same(&file("/w/a.ts", Some(24), DiffScope::Branch)));
        assert!(!a.same(&file("/w/b.ts", None, DiffScope::Session)));
        let session = SidePanelTarget::Changes {
            run: run(),
            scope: DiffScope::Session,
        };
        let branch = SidePanelTarget::Changes {
            run: run(),
            scope: DiffScope::Branch,
        };
        assert!(session.same(&branch));
        assert!(!session.same(&a));
        assert!(file("/w/a.ts", Some(2), DiffScope::Session).at_line());
        assert!(!a.at_line() && !session.at_line());
    }

    #[test]
    fn switching_the_lists_scope_does_not_add_a_step() {
        let mut panel = SidePanelHistory::opened(
            None,
            task(1),
            SidePanelTarget::Changes {
                run: run(),
                scope: DiffScope::Session,
            },
        );
        if let SidePanelTarget::Changes { scope, .. } = &mut panel.entry_mut().target {
            *scope = DiffScope::Branch;
        }
        assert!(!panel.can_go_back());
        // The chip asks for the session's changes again: back to that scope.
        let panel = SidePanelHistory::opened(
            Some(panel),
            task(1),
            SidePanelTarget::Changes {
                run: run(),
                scope: DiffScope::Session,
            },
        );
        assert!(!panel.can_go_back());
        assert_eq!(panel.entry().target.scope(), DiffScope::Session);
    }

    #[test]
    fn open_session_brings_forward_the_file_at_its_line_or_the_changes() {
        assert_eq!(
            file("/w/a.ts", Some(24), DiffScope::Session).reveal(),
            SessionReveal::File {
                path: "/w/a.ts".into(),
                task_run_id: Some(run()),
                line: Some(24),
            }
        );
        assert_eq!(
            SidePanelTarget::Changes {
                run: run(),
                scope: DiffScope::Branch
            }
            .reveal(),
            SessionReveal::Changes
        );
        assert_eq!(
            SessionReveal::file_reference("/w/a.ts", Some(24)),
            "/w/a.ts:24"
        );
        assert_eq!(SessionReveal::file_reference("/w/a.ts", None), "/w/a.ts");
    }

    #[test]
    fn the_heading_names_the_file_and_the_line_asked_for() {
        assert_eq!(file_heading("/w/src/rate.ts", Some(2)), "rate.ts:2");
        assert_eq!(file_heading("/w/docs/notes.md", None), "notes.md");
    }

    #[test]
    fn the_change_list_is_sorted_badged_and_totalled() {
        use backend_protocol::DiffChangeKind::{Added, Deleted, Modified};
        let diffs = [
            entry("src/b.rs", Modified, 3, 1),
            entry("docs/new.md", Added, 10, 0),
            entry("old.txt", Deleted, 0, 4),
        ];
        let (rows, totals) = change_rows(&diffs, true);
        assert_eq!(
            rows.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
            ["docs/new.md", "old.txt", "src/b.rs"]
        );
        assert_eq!(
            rows.iter().map(|r| r.badge).collect::<Vec<_>>(),
            [Some(ChangeBadge::New), Some(ChangeBadge::Deleted), None]
        );
        // A deleted file has nothing to open.
        assert_eq!(
            rows.iter().map(|r| r.openable).collect::<Vec<_>>(),
            [true, false, true]
        );
        assert_eq!(totals, (13, 5));
        // Without the worktree no row opens.
        assert!(change_rows(&diffs, false).0.iter().all(|r| !r.openable));
    }

    #[test]
    fn the_change_list_is_derived_once_per_revision() {
        use backend_protocol::DiffChangeKind::Modified;
        let key = (run(), DiffScope::Session);
        let diffs = Arc::new(vec![
            entry("b.rs", Modified, 1, 0),
            entry("a.rs", Modified, 2, 3),
        ]);
        let mut slot = None;
        let first = edge_change_list(&mut slot, key, &diffs, true).rows.clone();
        assert_eq!(first[0].path, "a.rs");
        let scroll = slot.as_ref().unwrap().scroll.clone();
        // The same revision reuses the rows.
        let again = edge_change_list(&mut slot, key, &diffs, true).rows.clone();
        assert!(Rc::ptr_eq(&first, &again));

        // A new revision re-derives them and keeps the scroll position.
        let next = Arc::new(vec![entry("c.rs", Modified, 5, 0)]);
        let list = edge_change_list(&mut slot, key, &next, true);
        assert!(!Rc::ptr_eq(&first, &list.rows));
        assert_eq!(list.totals, (5, 0));
        assert!(Rc::ptr_eq(&scroll.0, &list.scroll.0));

        // Losing the worktree re-derives; another scope starts a new list.
        assert!(!edge_change_list(&mut slot, key, &next, false).rows[0].openable);
        let branch = edge_change_list(&mut slot, (run(), DiffScope::Branch), &next, false);
        assert!(!Rc::ptr_eq(&scroll.0, &branch.scroll.0));
    }

    #[test]
    fn binary_omitted_or_empty_changes_do_not_show_as_a_diff() {
        let shown = entry("a.rs", backend_protocol::DiffChangeKind::Modified, 1, 1).diff;
        assert!(shows_as_diff(&shown));
        assert!(!shows_as_diff(&backend_protocol::Diff {
            is_binary: true,
            ..shown.clone()
        }));
        assert!(!shows_as_diff(&backend_protocol::Diff {
            content_omitted: true,
            ..shown.clone()
        }));
        assert!(!shows_as_diff(&backend_protocol::Diff {
            old_content: None,
            new_content: None,
            ..shown.clone()
        }));
        assert!(shows_as_diff(&backend_protocol::Diff {
            old_content: None,
            ..shown
        }));
    }

    #[test]
    fn an_unreadable_file_goes_to_its_own_app_once_and_stays_in_the_panel() {
        let mut handoffs = ExternalHandoffs::default();
        assert!(handoffs.begin("/w/a.docx", "not text"));
        assert_eq!(
            handoffs.get("/w/a.docx"),
            Some(&Handoff::Opened {
                reason: "not text".into()
            })
        );
        // Shown again (a re-render, back and forward): not opened again.
        assert!(!handoffs.begin("/w/a.docx", "not text"));
        // The panel keeps the entry: the notice takes the viewer's place.
        assert!(handoffs.get("/w/a.docx").is_some());
        assert!(handoffs.get("/w/b.md").is_none());
    }

    #[test]
    fn a_failed_hand_off_keeps_both_reasons() {
        let mut handoffs = ExternalHandoffs::default();
        assert!(handoffs.begin("/w/gone.md", "No such file"));
        handoffs.fail("/w/gone.md", "no app".into());
        assert_eq!(
            handoffs.get("/w/gone.md"),
            Some(&Handoff::Failed {
                reason: "No such file".into(),
                error: "no app".into(),
            })
        );
    }

    #[test]
    fn closing_the_panel_forgets_what_was_handed_off() {
        let mut handoffs = ExternalHandoffs::default();
        assert!(handoffs.begin("/w/a.docx", "not text"));
        handoffs.clear();
        assert!(handoffs.get("/w/a.docx").is_none());
        assert!(handoffs.begin("/w/a.docx", "not text"));
    }

    #[test]
    fn a_code_files_source_reads_as_the_file() {
        assert_eq!(
            mode_label(FileViewMode::Source, PanelKind::Code),
            T::FileViewFile
        );
        assert_eq!(
            mode_label(FileViewMode::Source, PanelKind::Text),
            T::FileViewFile
        );
        assert_eq!(
            mode_label(FileViewMode::Source, PanelKind::Markdown),
            T::FilePropertySource
        );
        assert_eq!(
            mode_label(FileViewMode::Diff, PanelKind::Html),
            T::DiffViewerTitle
        );
        assert_eq!(
            mode_label(FileViewMode::Table, PanelKind::Table { xlsx: false }),
            T::EdgePanelTable
        );
        assert_eq!(
            mode_label(FileViewMode::Preview, PanelKind::Markdown),
            T::FilePreviewTitle
        );
    }

    #[test]
    fn unresolved_file_and_diff_paths_have_explicit_notice_reasons() {
        let no_resource =
            resolve_panel_path(None::<()>, |_| unreachable!("no resource to resolve"));
        assert_eq!(no_resource, Err(PanelPathError::ResourceUnavailable));
        let no_workspace = resolve_panel_path(Some(()), |_| None);
        assert_eq!(no_workspace, Err(PanelPathError::WorkspaceUnavailable));
        // Resolution does not require a file to exist: deleted diff entries
        // must remain openable from their supplied diff.
        let deleted = PathBuf::from("/scratch/deleted.md");
        assert_eq!(resolve_panel_path(Some(deleted.clone()), Some), Ok(deleted));
    }
}
