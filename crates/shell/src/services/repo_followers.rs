use std::collections::HashSet;
use std::time::Duration;

use super::backend::Backend;
use backend_protocol::{ProjectId, RunId, StreamEvent, WorkspaceScope};
use futures::FutureExt as _;
use ui_core::host::Tick;
use uuid::Uuid;

use super::session_driver::CdpBrowserFollower;
use super::{
    rt, CbaseInvalidation, CdpBrowserSpec, GalleryResult, OpenDocumentInvalidation, SharedApiState,
};

pub(super) struct ReviewEventFollower {
    pub(super) handle: rt::JoinHandle<()>,
    pub(super) release_at: Option<Tick>,
}

/// Follow filesystem/repository notifications for one mounted gallery. Event
/// bursts are collapsed with the same 300 ms window as source-control refresh,
/// then the authoritative media listing replaces the grid. A transient event
/// refresh failure deliberately keeps the last-good tiles visible; manual
/// refresh still exposes an explicit error state.
/// Follow only the `files` channel of a scope. Multiple watcher bursts collapse
/// into one report after `settle`. A reconnect/resync deliberately reports
/// `None`, which invalidates every path.
fn follow_file_changes(
    client: Backend,
    scope: backend_protocol::GitScope,
    settle: Duration,
    report: impl Fn(Option<Vec<String>>) + Send + 'static,
) -> rt::JoinHandle<()> {
    rt::spawn(async move {
        let mut events = client.subscribe_repo_events(scope);
        let mut debounce = rt::time::sleep(Duration::from_secs(86_400));
        let mut scheduled = false;
        let mut all_paths = false;
        let mut paths = HashSet::new();

        loop {
            futures::select! {
                event = events.recv().fuse() => {
                    let Some(event) = event else { break };
                    match event {
                        backend_protocol::RepoEventStreamEvent::Connected { reconnected: true }
                        | backend_protocol::RepoEventStreamEvent::Event(backend_protocol::RepoEventPayload::Resync) => {
                            all_paths = true;
                            scheduled = true;
                        }
                        backend_protocol::RepoEventStreamEvent::Event(
                            backend_protocol::RepoEventPayload::Files { paths: changed },
                        ) => {
                            scheduled = true;
                            match changed {
                                Some(changed) if !all_paths => paths.extend(changed),
                                Some(_) => {}
                                None => all_paths = true,
                            }
                        }
                        backend_protocol::RepoEventStreamEvent::Disconnected(error) => {
                            tracing::debug!(target: "backend", ?scope, %error, "file change stream disconnected");
                            continue;
                        }
                        backend_protocol::RepoEventStreamEvent::Connected { reconnected: false }
                        | backend_protocol::RepoEventStreamEvent::Event(backend_protocol::RepoEventPayload::Git { .. }) => continue,
                    }
                    debounce.reset(rt::time::now().saturating_add(settle));
                }
                () = rt::gate(scheduled, &mut debounce).fuse() => {
                    report((!all_paths).then(|| paths.drain().collect()));
                    scheduled = false;
                    all_paths = false;
                    paths.clear();
                }
            }
        }
    })
}

/// Mounted cbase documents settle for the original 250 ms before re-querying.
pub(super) fn follow_cbase_repo_events(
    client: Backend,
    api: SharedApiState,
    project_id: ProjectId,
) -> rt::JoinHandle<()> {
    follow_file_changes(
        client,
        backend_protocol::GitScope::Project(project_id),
        Duration::from_millis(knowledge_view::CBASE_REFRESH_SETTLE_MS),
        move |paths| api.publish_cbase_invalidation(CbaseInvalidation { project_id, paths }),
    )
}

/// Open text documents follow the disk, so an agent's edit shows up as it
/// lands; the short window only collapses one write's burst of events.
pub(super) fn follow_open_document_repo_events(
    client: Backend,
    api: SharedApiState,
    scope: WorkspaceScope,
) -> rt::JoinHandle<()> {
    let git_scope = match scope {
        WorkspaceScope::Project(project_id) => backend_protocol::GitScope::Project(project_id),
        WorkspaceScope::Run(run_id) => backend_protocol::GitScope::Run(run_id),
    };
    follow_file_changes(client, git_scope, Duration::from_millis(50), move |paths| {
        api.publish_open_document_invalidation(OpenDocumentInvalidation { scope, paths })
    })
}

pub(super) fn follow_attached_workspace_events(
    client: Backend,
    api: SharedApiState,
    scope: WorkspaceScope,
    root: String,
) -> rt::JoinHandle<()> {
    rt::spawn(async move {
        let mut events = client.subscribe_attached_workspace_files(&root);
        let mut debounce = rt::time::sleep(Duration::from_secs(86_400));
        let mut scheduled = false;
        let mut paths = HashSet::new();
        let mut resync = false;
        loop {
            futures::select! {
                event = events.recv().fuse() => {
                    let Some(event) = event else { break; };
                    match event {
                        Some(path) => { paths.insert(format!("{}/{}", root.trim_end_matches('/'), path.trim_start_matches('/'))); }
                        None => resync = true,
                    }
                    scheduled = true;
                    debounce.reset(rt::time::now().saturating_add(Duration::from_millis(300)));
                }
                () = rt::gate(scheduled, &mut debounce).fuse() => {
                    api.request_workspace_tree(scope, Some(root.clone()), true);
                    api.publish_open_document_invalidation(OpenDocumentInvalidation { scope, paths: if resync { None } else { Some(paths.drain().collect()) } });
                    scheduled = false; resync = false; paths.clear();
                }
            }
        }
    })
}

#[derive(Default)]
struct DirectoryRefreshDebounce {
    deadlines: std::collections::BTreeMap<Option<String>, Tick>,
}

impl DirectoryRefreshDebounce {
    fn queue(&mut self, paths: Option<Vec<String>>, now: Tick) {
        let deadline = now.saturating_add(Duration::from_millis(300));
        if let Some(paths) = paths {
            for path in paths {
                let parent = crate::files_state::parent_relative_path(path.trim_start_matches('/'));
                self.deadlines
                    .insert((!parent.is_empty()).then(|| parent.to_string()), deadline);
            }
        } else {
            self.deadlines.clear();
            self.deadlines.insert(None, deadline);
        }
    }

    fn next_deadline(&self) -> Option<Tick> {
        self.deadlines.values().copied().min()
    }

    fn drain_due(&mut self, now: Tick) -> Vec<Option<String>> {
        let due = self
            .deadlines
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .map(|(parent, _)| parent.clone())
            .collect::<Vec<_>>();
        for parent in &due {
            self.deadlines.remove(parent);
        }
        due
    }
}

fn workspace_tree_event_paths(
    event: backend_protocol::RepoEventStreamEvent,
) -> Option<Option<Vec<String>>> {
    use backend_protocol::{RepoEventPayload, RepoEventStreamEvent};
    match event {
        RepoEventStreamEvent::Connected { .. }
        | RepoEventStreamEvent::Event(RepoEventPayload::Resync) => Some(None),
        RepoEventStreamEvent::Event(RepoEventPayload::Files { paths }) => Some(paths),
        _ => None,
    }
}

pub(super) fn follow_workspace_tree_events(
    client: Backend,
    api: SharedApiState,
    scope: WorkspaceScope,
) -> rt::JoinHandle<()> {
    let git_scope = match scope {
        WorkspaceScope::Project(id) => backend_protocol::GitScope::Project(id),
        WorkspaceScope::Run(id) => backend_protocol::GitScope::Run(id),
    };
    rt::spawn(async move {
        let mut events = client.subscribe_repo_events(git_scope);
        let mut pending = DirectoryRefreshDebounce::default();
        let mut debounce = rt::time::sleep(Duration::from_secs(86_400));
        loop {
            futures::select! {
                event = events.recv().fuse() => {
                    let Some(event) = event else { break; };
                    if let Some(paths) = workspace_tree_event_paths(event) {
                        pending.queue(paths, rt::time::now());
                    } else {
                        continue;
                    }
                }
                () = rt::gate(pending.next_deadline().is_some(), &mut debounce).fuse() => {
                    let due = pending.drain_due(rt::time::now());
                    if due.iter().any(Option::is_none) { api.refresh_workspace_tree_paths(scope, None); }
                    else { for parent in due { api.request_workspace_tree(scope, parent, true); } }
                }
            }
            if let Some(deadline) = pending.next_deadline() {
                debounce.reset(deadline);
            }
        }
    })
}

pub(super) fn follow_gallery_repo_events(
    client: Backend,
    api: SharedApiState,
    scope: WorkspaceScope,
    generation: u64,
) -> rt::JoinHandle<()> {
    rt::spawn(async move {
        let git_scope = match scope {
            WorkspaceScope::Project(project_id) => backend_protocol::GitScope::Project(project_id),
            WorkspaceScope::Run(run_id) => backend_protocol::GitScope::Run(run_id),
        };
        let mut events = client.subscribe_repo_events(git_scope);
        let mut debounce = rt::time::sleep(Duration::from_secs(86_400));
        let mut refresh_scheduled = false;

        loop {
            futures::select! {
                event = events.recv().fuse() => {
                    let Some(event) = event else { break };
                    let should_refresh = match event {
                        backend_protocol::RepoEventStreamEvent::Connected { reconnected } => reconnected,
                        backend_protocol::RepoEventStreamEvent::Event(_) => true,
                        backend_protocol::RepoEventStreamEvent::Disconnected(error) => {
                            tracing::debug!(target: "backend", ?scope, %error, "gallery repository event stream disconnected");
                            false
                        }
                    };
                    if should_refresh {
                        refresh_scheduled = true;
                        debounce.reset(rt::time::now().saturating_add(Duration::from_millis(300)));
                    }
                }
                () = rt::gate(refresh_scheduled, &mut debounce).fuse() => {
                    refresh_scheduled = false;
                    match client
                        .list_workspace_media(scope, &backend_protocol::MediaQuery { limit: Some(2000) })
                        .await
                    {
                        Ok(envelope) => api.publish_gallery(GalleryResult {
                            scope,
                            generation,
                            result: Ok(envelope),
                        }),
                        Err(error) => tracing::warn!(
                            target: "backend",
                            ?scope,
                            %error,
                            "gallery repository-event refresh failed; retaining last-good tiles"
                        ),
                    }
                }
            }
        }
    })
}

pub(super) fn follow_cdp_browser(
    client: Backend,
    api: SharedApiState,
    tab_id: Uuid,
    spec: CdpBrowserSpec,
) -> CdpBrowserFollower {
    let mut subscription = client.subscribe_browser(backend_protocol::BrowserQuery {
        url: spec.initial_url.clone(),
        headless: Some(spec.headless),
        width: None,
        height: None,
    });
    let commands = subscription.commands.clone();
    let handle = rt::spawn(async move {
        while let Some(event) = subscription.events.recv().await {
            api.publish_cdp_browser_event(tab_id, event);
        }
    });
    CdpBrowserFollower {
        spec,
        commands,
        handle,
    }
}

/// The least time between the starts of two review refreshes: one costs the
/// server a status scan, a decorated tree and full diffs.
const REVIEW_REFRESH_MIN_INTERVAL: Duration = Duration::from_secs(2);

/// Whether a repository notification can change the review snapshot: the
/// working tree, HEAD, the index, an in-progress operation, the upstream (a
/// remote-tracking ref) or the branch the review compares against. Another
/// branch moving changes none of it. With the base not known yet, any ref
/// change may be it.
pub(super) fn review_event_matters(
    payload: &backend_protocol::RepoEventPayload,
    base_branch: Option<&str>,
) -> bool {
    let kinds = [
        backend_protocol::GitStateKind::HeadMoved,
        backend_protocol::GitStateKind::IndexChanged,
        backend_protocol::GitStateKind::OperationChanged,
        backend_protocol::GitStateKind::RefsChanged,
    ];
    let relevant_ref = |name: &str| {
        backend_protocol::is_remote_tracking_ref(name)
            || base_branch.is_some_and(|base| backend_protocol::ref_names_branch(name, base))
    };
    backend_protocol::repo_event_matches(
        payload,
        &backend_protocol::RepoEventFilter {
            files: true,
            git: true,
            git_kinds: Some(&kinds),
            ref_filter: base_branch
                .is_some()
                .then_some(&relevant_ref as &dyn Fn(&str) -> bool),
        },
    )
}

/// Whether a review stream event makes the stored snapshot stale. Every
/// connect counts, the first one included: the stream only runs while the
/// review is on screen, so a snapshot kept from an earlier visit predates
/// whatever changed while no stream was watching.
pub(super) fn review_stream_requests_refresh(
    event: &backend_protocol::RepoEventStreamEvent,
    base_branch: Option<&str>,
) -> bool {
    match event {
        backend_protocol::RepoEventStreamEvent::Connected { .. } => true,
        backend_protocol::RepoEventStreamEvent::Event(payload) => {
            review_event_matters(payload, base_branch)
        }
        backend_protocol::RepoEventStreamEvent::Disconnected(_) => false,
    }
}

/// Spaces refresh starts by a minimum interval; a request inside it is kept
/// and paid once the interval has passed, so the last change is never lost.
#[derive(Debug)]
pub(super) struct RefreshThrottle {
    min_interval: Duration,
    last_start: Option<Tick>,
}

impl RefreshThrottle {
    pub(super) fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            last_start: None,
        }
    }

    /// When a refresh asked for at `now` may start.
    pub(super) fn start_at(&self, now: Tick) -> Tick {
        self.last_start
            .map_or(now, |last| last.saturating_add(self.min_interval).max(now))
    }

    pub(super) fn started(&mut self, now: Tick) {
        self.last_start = Some(now);
    }
}

/// Follow the notification-only repository stream and collapse event bursts
/// into one authoritative RPC refresh after the original 300 ms delay, with
/// refresh starts at least [`REVIEW_REFRESH_MIN_INTERVAL`] apart.
pub(super) fn follow_review_repo_events(
    client: Backend,
    api: SharedApiState,
    scope: backend_protocol::GitScope,
) -> rt::JoinHandle<()> {
    rt::spawn(async move {
        let mut events = client.subscribe_repo_events(scope);
        let mut debounce = rt::time::sleep(Duration::from_secs(86_400));
        let mut refresh_scheduled = false;
        let mut throttle = RefreshThrottle::new(REVIEW_REFRESH_MIN_INTERVAL);

        loop {
            futures::select! {
                event = events.recv().fuse() => {
                    let Some(event) = event else { break };
                    if let backend_protocol::RepoEventStreamEvent::Disconnected(error) = &event {
                        tracing::debug!(target: "backend", ?scope, %error, "repository event stream disconnected");
                    }
                    let should_refresh = review_stream_requests_refresh(
                        &event,
                        api.review_base_branch(scope).as_deref(),
                    );
                    if should_refresh && !refresh_scheduled {
                        refresh_scheduled = true;
                        let settled = rt::time::now().saturating_add(Duration::from_millis(300));
                        debounce.reset(throttle.start_at(settled));
                    }
                }
                () = rt::gate(refresh_scheduled, &mut debounce).fuse() => {
                    refresh_scheduled = false;
                    throttle.started(rt::time::now());
                    api.request_review_refresh(scope, crate::review_state::RefreshTrigger::Background);
                }
            }
        }
    })
}

pub(super) fn follow_run_diff_stream(
    client: Backend,
    api: SharedApiState,
    run_id: RunId,
) -> rt::JoinHandle<()> {
    rt::spawn(async move {
        let mut stream = client.subscribe_run_diff(run_id, None);
        while let Some(event) = stream.recv().await {
            match event {
                StreamEvent::Snapshot(document) | StreamEvent::Update(document) => {
                    api.publish_run_diff(
                        run_id,
                        backend_protocol::run_diffs_from_document(&document),
                    );
                }
                StreamEvent::Disconnected(error) => {
                    api.publish_run_diff_disconnected(run_id, Some(error));
                }
                StreamEvent::Finished => {
                    api.publish_run_diff_disconnected(run_id, None);
                    break;
                }
                StreamEvent::Frame(_) => {}
            }
        }
    })
}

#[cfg(test)]
mod tree_refresh_tests {
    use super::*;

    #[test]
    fn mounting_the_tree_resyncs_changes_made_while_another_panel_was_open() {
        assert_eq!(
            workspace_tree_event_paths(backend_protocol::RepoEventStreamEvent::Connected {
                reconnected: false
            }),
            Some(None)
        );
    }

    #[test]
    fn a_busy_parent_does_not_delay_a_different_directory() {
        let now = Tick(1_000_000);
        let mut pending = DirectoryRefreshDebounce::default();
        pending.queue(Some(vec!["a/one.md".into(), "b/two.md".into()]), now);
        pending.queue(
            Some(vec!["b/three.md".into()]),
            now.saturating_add(Duration::from_millis(200)),
        );
        assert!(pending
            .drain_due(now.saturating_add(Duration::from_millis(299)))
            .is_empty());
        assert_eq!(
            pending.drain_due(now.saturating_add(Duration::from_millis(300))),
            [Some("a".into())]
        );
        assert_eq!(
            pending.drain_due(now.saturating_add(Duration::from_millis(500))),
            [Some("b".into())]
        );
        assert!(pending.next_deadline().is_none());
    }

    #[test]
    fn reconnect_invalidates_the_root_and_coalesces_earlier_paths() {
        let now = Tick(1_000_000);
        let mut pending = DirectoryRefreshDebounce::default();
        pending.queue(Some(vec!["a/one.md".into()]), now);
        pending.queue(None, now.saturating_add(Duration::from_millis(10)));
        assert_eq!(
            pending.drain_due(now.saturating_add(Duration::from_millis(310))),
            [None]
        );
    }
}

#[cfg(test)]
mod review_refresh_tests {
    use backend_protocol::{GitStateKind, RepoEventPayload};

    use super::*;

    fn git(kinds: &[GitStateKind], refs: Option<&[&str]>) -> RepoEventPayload {
        RepoEventPayload::Git {
            kinds: kinds.to_vec(),
            refs: refs.map(|refs| refs.iter().map(|name| (*name).to_owned()).collect()),
        }
    }

    #[test]
    fn opening_the_review_stream_refreshes_a_snapshot_taken_before_it() {
        // Switching back to a session reopens its stream once the previous
        // one was released; changes made while it was closed were never
        // observed, so the first connect must refresh as a reconnect does.
        for reconnected in [false, true] {
            assert!(review_stream_requests_refresh(
                &backend_protocol::RepoEventStreamEvent::Connected { reconnected },
                Some("main"),
            ));
        }
        assert!(!review_stream_requests_refresh(
            &backend_protocol::RepoEventStreamEvent::Disconnected("closed".into()),
            Some("main"),
        ));
    }

    #[test]
    fn another_branch_moving_does_not_refresh_the_review() {
        let other = git(&[GitStateKind::RefsChanged], Some(&["refs/heads/ch/a1"]));
        assert!(!review_event_matters(&other, Some("main")));
        assert!(
            review_event_matters(&other, None),
            "until the base is known, any ref may be it"
        );
    }

    #[test]
    fn the_base_branch_the_upstream_and_the_worktree_refresh_it() {
        for refs in [
            ["refs/heads/main"],
            ["refs/remotes/origin/main"],
            ["refs/remotes/origin/ch/a1"],
        ] {
            assert!(review_event_matters(
                &git(&[GitStateKind::RefsChanged], Some(&refs)),
                Some("main")
            ));
        }
        for kind in [
            GitStateKind::HeadMoved,
            GitStateKind::IndexChanged,
            GitStateKind::OperationChanged,
        ] {
            assert!(review_event_matters(&git(&[kind], None), Some("main")));
        }
        assert!(review_event_matters(
            &RepoEventPayload::Files { paths: None },
            Some("main")
        ));
        assert!(review_event_matters(
            &git(&[GitStateKind::RefsChanged], None),
            Some("main")
        ));
    }

    #[test]
    fn refresh_starts_are_spaced_and_a_late_request_is_kept() {
        let now = Tick(1_000_000);
        let mut throttle = RefreshThrottle::new(Duration::from_secs(2));
        assert_eq!(
            throttle.start_at(now),
            now,
            "the first refresh is not delayed"
        );
        throttle.started(now);
        assert_eq!(
            throttle.start_at(now.saturating_add(Duration::from_millis(300))),
            now.saturating_add(Duration::from_secs(2))
        );
        let later = now.saturating_add(Duration::from_secs(5));
        assert_eq!(throttle.start_at(later), later);
    }
}
