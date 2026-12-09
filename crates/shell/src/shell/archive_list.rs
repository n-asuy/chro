//! A project's archived sessions, read a page at a time.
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
pub(super) struct ArchiveList {
    project_id: ProjectId,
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
    /// An empty list for `project_id` and the request for its first page.
    pub(super) fn open(project_id: ProjectId) -> (Self, PageRequest) {
        let mut list = Self {
            project_id,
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

    pub(super) fn project_id(&self) -> ProjectId {
        self.project_id
    }

    /// Start over with `search` and return the request for its first page.
    pub(super) fn search(&mut self, search: String) -> PageRequest {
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
        (self.loaded && !self.loading && self.has_more()).then(|| self.request())
    }

    fn request(&mut self) -> PageRequest {
        self.loading = true;
        let search = self.search.trim();
        PageRequest {
            generation: self.generation,
            query: SessionListQuery {
                project_id: Some(self.project_id),
                archived: true,
                q: (!search.is_empty()).then(|| search.to_string()),
                offset: self.rows.len(),
                limit: PAGE_SIZE,
                ..SessionListQuery::default()
            },
        }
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

    #[test]
    fn opening_asks_for_the_first_archived_page_of_the_project() {
        let project = project();
        let (list, request) = ArchiveList::open(project);
        assert_eq!(request.query.project_id, Some(project));
        assert!(request.query.archived);
        assert_eq!(request.query.q, None);
        assert_eq!(request.query.offset, 0);
        assert_eq!(request.query.limit, PAGE_SIZE);
        assert!(list.is_pending());
        assert!(list.rows().is_empty());
    }

    #[test]
    fn the_next_page_starts_after_the_loaded_rows() {
        let (mut list, first) = ArchiveList::open(project());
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
        let (mut list, first) = ArchiveList::open(project());
        let search = list.search("  deploy ".into());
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
        let (mut list, first) = ArchiveList::open(project());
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
        let (_closed, stale) = ArchiveList::open(project);
        let (mut list, current) = ArchiveList::open(project);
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
        let (mut list, first) = ArchiveList::open(project());
        assert!(!list.shows_footer(), "nothing loaded yet");
        list.receive(first.generation, page(&[row("a")], 2));
        assert!(list.shows_footer());
        assert_eq!(list.item_count(), 2);
        let next = list.next_page().expect("one more session");
        list.receive(next.generation, page(&[row("b")], 2));
        assert!(!list.shows_footer(), "everything is loaded");
        assert_eq!(list.item_count(), 2);
        let next = list.search(String::new());
        list.receive(next.generation, page(&[row("a")], 1));
        list.receive(next.generation, Err("offline".into()));
        assert!(list.shows_footer(), "a failed page offers a retry");
    }

    #[test]
    fn a_failed_page_is_reported_and_can_be_asked_for_again() {
        let (mut list, first) = ArchiveList::open(project());
        list.receive(first.generation, Err("offline".into()));
        assert_eq!(list.error(), Some("offline"));
        assert!(!list.is_pending());
        assert!(!list.is_loading());
        let retry = list.search(String::new());
        assert_eq!(list.error(), None);
        list.receive(retry.generation, page(&[row("a")], 1));
        assert_eq!(list.rows().len(), 1);
    }

    #[gpui::test]
    fn thousands_of_archived_sessions_build_only_the_rows_in_view(cx: &mut gpui::TestAppContext) {
        const LOADED: usize = 3_000;
        let clock = std::rc::Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) =
            crate::shell::test_host::open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..10 {
                let tick = std::time::Duration::from_millis(50);
                clock.advance(tick);
                cx.executor().advance_clock(tick);
                cx.run_until_parked();
            }
        };
        let (mut list, request) = ArchiveList::open(project());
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
        settle(cx);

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
        settle(cx);
        assert_eq!(built(cx).last(), Some(&(LOADED - 1)));
        assert!(cx.debug_bounds("archived-session-more").is_some());
    }
}
