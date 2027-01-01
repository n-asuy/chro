//! Archived sessions for one project or all general chats, read a page at a time.
//!
//! The sidebar's task stream carries only unarchived sessions, so the archive
//! is not in the feed: it is asked for through the session-list RPC
//! (`archived=true`), one page per request, filtered on the server.

use std::sync::atomic::{AtomicU64, Ordering};

use backend_protocol::{ProjectId, SessionListItem, SessionListQuery, SessionPage, TaskId};

/// Unique across every list this process opens, so an answer can never be
/// taken by a list opened after its request was sent.
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Rows per request.
pub(super) const PAGE_SIZE: usize = 50;

/// A request this list wants sent. The answer is handed back to
/// [`ArchiveList::receive`] with the same `generation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PageRequest {
    pub generation: u64,
    pub query: SessionListQuery,
}

#[derive(Debug)]
pub(super) enum ArchiveScope {
    Project(ProjectId),
    Chats(Vec<ProjectId>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ArchiveTarget {
    Project(ProjectId),
    Chats,
}

#[derive(Debug)]
pub(super) struct ArchiveList {
    scope: ArchiveScope,
    search: String,
    rows: Vec<SessionListItem>,
    /// Matching archived sessions on the server, loaded or not.
    total: usize,
    /// Renewed by every search; answers to an older search are stale.
    generation: u64,
    loading: bool,
    /// The first page has arrived for the current search.
    loaded: bool,
    error: Option<String>,
}

impl ArchiveList {
    pub(super) fn open(mut scope: ArchiveScope) -> (Self, Option<PageRequest>) {
        if let ArchiveScope::Chats(ids) = &mut scope {
            ids.sort_unstable();
            ids.dedup();
        }
        let mut list = Self {
            scope,
            search: String::new(),
            rows: Vec::new(),
            total: 0,
            generation: 0,
            loading: false,
            loaded: false,
            error: None,
        };
        let request = list.search(String::new());
        (list, request)
    }

    pub(super) fn target(&self) -> ArchiveTarget {
        match self.scope {
            ArchiveScope::Project(id) => ArchiveTarget::Project(id),
            ArchiveScope::Chats(_) => ArchiveTarget::Chats,
        }
    }

    /// Start over with `search` and return the request for its first page.
    pub(super) fn search(&mut self, search: String) -> Option<PageRequest> {
        self.search = search;
        self.generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        self.rows.clear();
        self.total = 0;
        self.loaded = false;
        self.error = None;
        self.request()
    }

    /// The request for the next page, unless one is in flight or every
    /// matching session is already loaded.
    pub(super) fn next_page(&mut self) -> Option<PageRequest> {
        if !self.loaded || self.loading || !self.has_more() {
            return None;
        }
        self.request()
    }

    fn request(&mut self) -> Option<PageRequest> {
        let ids = match &self.scope {
            ArchiveScope::Project(id) => std::slice::from_ref(id),
            ArchiveScope::Chats(ids) => ids.as_slice(),
        };
        let (project_id, project_ids) = match ids {
            // Omitting both filters would fetch every project's archive.
            [] => {
                self.loaded = true;
                self.loading = false;
                return None;
            }
            [id] => (Some(*id), None),
            ids => {
                let csv = ids
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(",");
                (None, Some(csv))
            }
        };
        self.loading = true;
        let search = self.search.trim();
        Some(PageRequest {
            generation: self.generation,
            query: SessionListQuery {
                project_id,
                project_ids,
                archived: true,
                q: (!search.is_empty()).then(|| search.to_string()),
                offset: self.rows.len(),
                limit: PAGE_SIZE,
                ..SessionListQuery::default()
            },
        })
    }

    /// Take the answer to a request. Answers to an earlier search are ignored.
    pub(super) fn receive(&mut self, generation: u64, page: Result<SessionPage, String>) {
        if generation != self.generation {
            return;
        }
        self.loading = false;
        match page {
            Ok(page) => {
                self.loaded = true;
                self.error = None;
                for row in page.sessions {
                    if !self.rows.iter().any(|known| known.id == row.id) {
                        self.rows.push(row);
                    }
                }
                self.total = usize::try_from(page.total)
                    .unwrap_or_default()
                    .max(self.rows.len());
            }
            Err(error) => self.error = Some(error),
        }
    }

    /// Drop a session that left the archive here (restored or deleted). The
    /// server drops it too, so the next page's offset stays aligned.
    pub(super) fn remove(&mut self, task_id: TaskId) {
        let before = self.rows.len();
        self.rows.retain(|row| row.id != task_id);
        if self.rows.len() < before {
            self.total = self.total.saturating_sub(1);
        }
    }

    pub(super) fn rows(&self) -> &[SessionListItem] {
        &self.rows
    }

    pub(super) fn row(&self, index: usize) -> Option<&SessionListItem> {
        self.rows.get(index)
    }

    /// Matching sessions not loaded yet.
    pub(super) fn remaining(&self) -> usize {
        self.total.saturating_sub(self.rows.len())
    }

    pub(super) fn has_more(&self) -> bool {
        self.remaining() > 0
    }

    pub(super) fn is_loading(&self) -> bool {
        self.loading
    }

    /// No answer has arrived for the current search yet.
    pub(super) fn is_pending(&self) -> bool {
        !self.loaded && self.error.is_none()
    }

    pub(super) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Whether the list ends in a footer row: more to load, or a page that
    /// failed after some rows arrived.
    pub(super) fn shows_footer(&self) -> bool {
        !self.rows.is_empty() && (self.has_more() || self.error.is_some())
    }

    /// Rows the popover's virtual list holds: the sessions, then the footer.
    pub(super) fn item_count(&self) -> usize {
        self.rows.len() + usize::from(self.shows_footer())
    }
}

/// The first eight hex digits of a session id, as its row shows it.
pub(super) fn short_id(id: TaskId) -> String {
    let mut digits = id.0.simple().to_string();
    digits.truncate(8);
    digits
}

#[cfg(test)]
mod tests {
    use super::*;
    use backend_protocol::TaskStatus;
    use chrono::Utc;
    use uuid::Uuid;

    fn project() -> ProjectId {
        ProjectId(Uuid::new_v4())
    }

    fn task() -> TaskId {
        TaskId(Uuid::new_v4())
    }

    fn row(title: &str) -> SessionListItem {
        SessionListItem {
            id: task(),
            project_id: project(),
            title: title.into(),
            status: TaskStatus::Cancelled,
            branch: None,
            worktree_deleted: false,
            active_session_id: None,
            awaiting_input: false,
            updated_at: Utc::now(),
            last_executor: None,
            last_summary: None,
            note: None,
            forked_from_title: None,
            delegated_from_id: None,
        }
    }

    fn page(rows: &[SessionListItem], total: i64) -> Result<SessionPage, String> {
        Ok(SessionPage {
            sessions: rows.to_vec(),
            total,
        })
    }

    fn open_project(id: ProjectId) -> (ArchiveList, PageRequest) {
        let (list, request) = ArchiveList::open(ArchiveScope::Project(id));
        (list, request.unwrap())
    }

    #[test]
    fn chats_without_projects_never_request_an_unfiltered_page() {
        let (mut list, request) = ArchiveList::open(ArchiveScope::Chats(vec![]));
        assert_eq!(request, None);
        assert!(list.loaded && !list.loading);
        assert_eq!(list.search("login".into()), None);
        assert_eq!(list.next_page(), None);
        assert!(list.loaded && !list.loading);
        assert_eq!(list.total, 0);
        assert!(list.rows().is_empty());
    }

    #[test]
    fn a_single_chat_project_uses_the_existing_project_filter() {
        let id = project();
        let (list, request) = ArchiveList::open(ArchiveScope::Chats(vec![id]));
        assert_eq!(list.target(), ArchiveTarget::Chats);
        assert_eq!(request.unwrap().query, open_project(id).1.query);
    }

    #[test]
    fn chat_search_and_paging_keep_the_same_distinct_project_ids() {
        let a = ProjectId(Uuid::from_u128(1));
        let b = ProjectId(Uuid::from_u128(2));
        let (mut list, first) = ArchiveList::open(ArchiveScope::Chats(vec![b, a, b]));
        let search = list.search(" login ".into()).unwrap();
        assert_eq!(search.query.q.as_deref(), Some("login"));
        list.receive(search.generation, page(&[row("login")], 2));
        let next = list.next_page().unwrap();
        assert_eq!(next.query.offset, 1);
        assert_eq!(next.query.q, search.query.q);
        for request in [first.unwrap(), search, next] {
            assert!(request.query.archived);
            assert_eq!(request.query.project_id, None);
            assert_eq!(request.query.project_ids, Some(format!("{a},{b}")));
        }
    }

    #[test]
    fn opening_asks_for_the_first_archived_page_of_the_project() {
        let project = project();
        let (list, request) = open_project(project);
        assert_eq!(request.query.project_id, Some(project));
        assert_eq!(request.query.project_ids, None);
        assert!(request.query.archived);
        assert_eq!(request.query.q, None);
        assert_eq!(request.query.offset, 0);
        assert_eq!(request.query.limit, PAGE_SIZE);
        assert!(list.is_pending());
        assert!(list.rows().is_empty());
    }

    #[test]
    fn the_next_page_starts_after_the_loaded_rows() {
        let (mut list, first) = open_project(project());
        assert_eq!(list.next_page(), None, "the first page is still in flight");
        let rows = [row("a"), row("b")];
        list.receive(first.generation, page(&rows, 5));
        assert_eq!(list.remaining(), 3);
        let next = list.next_page().expect("three sessions are not loaded");
        assert_eq!(next.query.offset, 2);
        assert_eq!(list.next_page(), None, "one page at a time");
        list.receive(next.generation, page(&[row("c"), row("d"), row("e")], 5));
        assert!(!list.has_more());
        assert_eq!(list.next_page(), None);
    }

    #[test]
    fn a_search_runs_on_the_server_and_drops_answers_to_the_previous_one() {
        let (mut list, first) = open_project(project());
        let search = list.search("  deploy ".into()).unwrap();
        assert_eq!(search.query.q.as_deref(), Some("deploy"));
        assert_eq!(search.query.offset, 0);
        list.receive(first.generation, page(&[row("stale")], 1));
        assert!(list.rows().is_empty(), "the unfiltered answer arrived late");
        assert!(list.is_pending());
        list.receive(search.generation, page(&[row("deploy fix")], 1));
        assert_eq!(list.rows()[0].title, "deploy fix");
    }

    #[test]
    fn removing_a_restored_session_keeps_the_next_offset_aligned() {
        let (mut list, first) = open_project(project());
        let rows = [row("a"), row("b")];
        list.receive(first.generation, page(&rows, 3));
        list.remove(rows[0].id);
        list.remove(task());
        assert_eq!(list.rows().len(), 1);
        assert_eq!(list.remaining(), 1);
        assert_eq!(list.next_page().unwrap().query.offset, 1);
    }

    #[test]
    fn a_list_opened_again_ignores_answers_meant_for_the_previous_one() {
        let project = project();
        let (_closed, stale) = open_project(project);
        let (mut list, current) = open_project(project);
        list.receive(stale.generation, page(&[row("stale")], 1));
        assert!(list.is_pending());
        list.receive(current.generation, page(&[row("current")], 1));
        assert_eq!(list.rows()[0].title, "current");
    }

    #[test]
    fn a_short_id_is_the_first_eight_lowercase_hex_digits() {
        let id = TaskId(Uuid::parse_str("ABCDEF12-3456-4789-8abc-def012345678").unwrap());
        assert_eq!(short_id(id), "abcdef12");
    }

    #[test]
    fn the_footer_row_follows_loaded_rows_while_more_remain_or_a_page_failed() {
        let (mut list, first) = open_project(project());
        assert!(!list.shows_footer(), "nothing loaded yet");
        list.receive(first.generation, page(&[row("a")], 2));
        assert!(list.shows_footer());
        assert_eq!(list.item_count(), 2);
        let next = list.next_page().expect("one more session");
        list.receive(next.generation, page(&[row("b")], 2));
        assert!(!list.shows_footer(), "everything is loaded");
        assert_eq!(list.item_count(), 2);
        let next = list.search(String::new()).unwrap();
        list.receive(next.generation, page(&[row("a")], 1));
        list.receive(next.generation, Err("offline".into()));
        assert!(list.shows_footer(), "a failed page offers a retry");
    }

    #[test]
    fn a_failed_page_is_reported_and_can_be_asked_for_again() {
        let (mut list, first) = open_project(project());
        list.receive(first.generation, Err("offline".into()));
        assert_eq!(list.error(), Some("offline"));
        assert!(!list.is_pending());
        assert!(!list.is_loading());
        let retry = list.search(String::new()).unwrap();
        assert_eq!(list.error(), None);
        list.receive(retry.generation, page(&[row("a")], 1));
        assert_eq!(list.rows().len(), 1);
    }

    fn settle(clock: &crate::shell::host::ManualClock, cx: &mut gpui::VisualTestContext) {
        for _ in 0..10 {
            let tick = std::time::Duration::from_millis(50);
            clock.advance(tick);
            cx.executor().advance_clock(tick);
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn chats_archive_toggles_without_collapsing_and_restores_an_old_chat(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::session_preferences::{collapsed_sections, SidebarSection};
        use crate::shell::sidebar::SessionListBody;
        use crate::shell::test_host::{open_fixture_project, open_window_holding_requests};

        let clock = std::rc::Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window, host) =
            open_window_holding_requests(clock.clone(), "/rpc/session-list", cx);
        let cx = &mut window;
        open_fixture_project(&shell, cx);
        settle(&clock, cx);
        let toggle = |cx: &mut gpui::VisualTestContext| {
            let button = cx
                .debug_bounds("sidebar-chats-archive")
                .expect("Chats archive action");
            cx.simulate_click(button.center(), gpui::Modifiers::none());
            settle(&clock, cx);
            cx.update(|_, cx| {
                let shell = shell.read(cx);
                assert!(!collapsed_sections(&shell.draft_ui_state).contains(&SidebarSection::Chats));
                shell.archive_list.as_ref().map(ArchiveList::target)
            })
        };
        assert_eq!(toggle(cx), Some(ArchiveTarget::Chats));
        assert!(host.held_requests().is_empty());
        assert_eq!(toggle(cx), None);

        let archived = row("Earlier chat");
        let current = project();
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let mut general = shell.sessions.read(cx).backend_projects()[0].clone();
                general.is_general = true;
                for (id, path) in [(archived.project_id, "/old"), (current, "/current")] {
                    general.id = id;
                    general.git_repo_path = path.into();
                    general.is_current_general = id == current;
                    shell.api.publish_project_record(general.clone());
                }
                let feed = shell.feed.take().unwrap();
                shell.apply_ui_feed(feed, cx);
            });
        });
        assert_eq!(toggle(cx), Some(ArchiveTarget::Chats));
        assert_eq!(host.held_requests(), ["/rpc/session-list"]);
        cx.update(|_, cx| {
            let list = shell.read(cx).archive_list.as_ref().unwrap();
            let ArchiveScope::Chats(ids) = &list.scope else {
                panic!("expected general chat projects");
            };
            let mut expected = [archived.project_id, current];
            expected.sort_unstable();
            assert_eq!(ids, &expected);
        });
        host.answer_held_request(200, serde_json::json!({"sessions": [archived], "total": 1}));
        settle(&clock, cx);
        let restore = cx
            .debug_bounds("restore-archived-session-0")
            .expect("restore action");
        cx.simulate_click(restore.center(), gpui::Modifiers::none());
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                assert!(shell.archive_list.is_none());
                let changes = shell.api.drain_task_status_changes();
                assert_eq!(changes.len(), 1);
                assert_eq!(changes[0].task_id, archived.id);
                assert_eq!(changes[0].status, TaskStatus::Pending);

                // Deliver the updated record as the session driver does after the PATCH.
                let mut task = crate::shell::session::optimistic_new_task_row(
                    workspace::TabId(archived.id.0),
                    archived.project_id,
                    archived.title,
                    archived.updated_at,
                );
                task.status = changes[0].status.clone();
                shell.api.publish_task_record(task);
                let feed = shell.feed.take().unwrap();
                shell.apply_ui_feed(feed, cx);
                let SessionListBody::Projects { chats, .. } = shell.session_list(cx).body else {
                    panic!("expected project grouping");
                };
                assert_eq!(chats.len(), 1);
                assert_eq!(chats[0].id, archived.id);
            });
        });
    }

    #[gpui::test]
    fn thousands_of_archived_sessions_build_only_the_rows_in_view(cx: &mut gpui::TestAppContext) {
        const LOADED: usize = 3_000;
        let clock = std::rc::Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) =
            crate::shell::test_host::open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        let (mut list, request) = open_project(project());
        let rows = (0..LOADED)
            .map(|index| row(&format!("archived {index}")))
            .collect::<Vec<_>>();
        list.receive(request.generation, page(&rows, 5_000));
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.archive_list = Some(list);
                cx.notify();
            })
        });
        settle(&clock, cx);

        let built = |cx: &mut gpui::VisualTestContext| {
            (0..LOADED)
                .filter(|index| {
                    let selector: &'static str =
                        Box::leak(format!("archived-session-{index}").into_boxed_str());
                    cx.debug_bounds(selector).is_some()
                })
                .collect::<Vec<_>>()
        };
        let visible = built(cx);
        assert_eq!(visible.first(), Some(&0), "the list starts at the top");
        assert!(
            visible.len() <= 16,
            "a 400 px popover builds a screenful of {LOADED} rows, built {}",
            visible.len()
        );
        assert!(cx.debug_bounds("archived-session-more").is_none());

        // The footer that loads the next page is the last item, reachable
        // by scrolling.
        cx.update(|window, cx| {
            shell
                .read(cx)
                .archive_popover_scroll
                .scroll_to_item(LOADED, gpui::ScrollStrategy::Bottom);
            window.refresh();
        });
        settle(&clock, cx);
        assert_eq!(built(cx).last(), Some(&(LOADED - 1)));
        assert!(cx.debug_bounds("archived-session-more").is_some());
    }
}
