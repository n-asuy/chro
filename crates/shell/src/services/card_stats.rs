//! Lightweight live diff statistics for card surfaces, separate from the diff tab.
use super::*;

/// One change list of the side panel, shared between the stream and frames.
pub type PanelDiffs = Arc<Vec<backend_protocol::WorkingDiffEntry>>;

#[derive(Default)]
pub(super) struct CardStats {
    scopes: HashMap<String, RunId>,
    values: HashMap<RunId, (usize, usize)>,
    counts: HashMap<RunId, usize>,
    panel_scope: Option<(RunId, server_contract::DiffScope)>,
    /// The side panel's change lists. Shared, so a frame takes a handle
    /// instead of copying every file's contents, and replaced only when the
    /// list changes, so the handle's identity marks a revision.
    panel_values: HashMap<(RunId, server_contract::DiffScope), PanelDiffs>,
    panel_errors: HashMap<(RunId, server_contract::DiffScope), String>,
}
impl SharedApiState {
    pub fn set_card_stats_scope(&self, scope: &str, run: Option<RunId>) {
        let mut inner = self.inner.lock().unwrap();
        let state = &mut inner.conversation.card_stats;
        if let Some(run) = run {
            state.scopes.insert(scope.to_owned(), run);
        } else {
            state.scopes.remove(scope);
        }
    }
    pub fn set_panel_diff_scope(&self, scope: Option<(RunId, server_contract::DiffScope)>) {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .card_stats
            .panel_scope = scope;
    }
    pub(super) fn panel_diff_scope(&self) -> Option<(RunId, server_contract::DiffScope)> {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .card_stats
            .panel_scope
    }
    pub fn panel_diffs(&self, run: RunId, scope: server_contract::DiffScope) -> Option<PanelDiffs> {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .card_stats
            .panel_values
            .get(&(run, scope))
            .cloned()
    }
    pub fn panel_diff_error(
        &self,
        run: RunId,
        scope: server_contract::DiffScope,
    ) -> Option<String> {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .card_stats
            .panel_errors
            .get(&(run, scope))
            .cloned()
    }
    pub fn card_file_count(&self, run: RunId) -> usize {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .card_stats
            .counts
            .get(&run)
            .copied()
            .unwrap_or(0)
    }
    pub fn card_stats(&self, run: RunId) -> (usize, usize) {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .card_stats
            .values
            .get(&run)
            .copied()
            .unwrap_or_default()
    }
    pub(super) fn card_stats_runs(&self) -> HashSet<RunId> {
        self.inner
            .lock()
            .unwrap()
            .conversation
            .card_stats
            .scopes
            .values()
            .copied()
            .collect()
    }
    fn publish_card_stats(&self, run: RunId, values: (usize, usize), count: usize) {
        let mut inner = self.inner.lock().unwrap();
        let count_changed = inner.conversation.card_stats.counts.insert(run, count) != Some(count);
        if inner.conversation.card_stats.values.insert(run, values) != Some(values) || count_changed
        {
            self.bump_ui_revision(&mut inner);
        }
    }
}
pub(super) fn follow(
    client: crate::services::backend::Backend,
    api: SharedApiState,
    run: RunId,
) -> rt::JoinHandle<()> {
    rt::spawn(async move {
        let mut stream = client.subscribe_run_diff_scoped(
            run,
            Some(true),
            Some(server_contract::DiffScope::Session),
        );
        while let Some(event) = stream.recv().await {
            if let backend_protocol::StreamEvent::Snapshot(document)
            | backend_protocol::StreamEvent::Update(document) = event
            {
                let diffs = backend_protocol::run_diffs_from_document(&document);
                let values = diffs.iter().fold((0, 0), |(a, d), entry| {
                    (
                        a + entry.diff.additions.unwrap_or(0),
                        d + entry.diff.deletions.unwrap_or(0),
                    )
                });
                api.publish_card_stats(run, values, diffs.len());
            }
        }
    })
}
pub(super) fn follow_panel(
    client: crate::services::backend::Backend,
    api: SharedApiState,
    run: RunId,
    scope: server_contract::DiffScope,
) -> rt::JoinHandle<()> {
    rt::spawn(async move {
        let mut stream = client.subscribe_run_diff_scoped(run, None, Some(scope));
        while let Some(event) = stream.recv().await {
            let mut inner = api.inner.lock().unwrap();
            match event {
                backend_protocol::StreamEvent::Snapshot(document)
                | backend_protocol::StreamEvent::Update(document) => {
                    let diffs = backend_protocol::run_diffs_from_document(&document);
                    let stats = &mut inner.conversation.card_stats;
                    let cleared = stats.panel_errors.remove(&(run, scope)).is_some();
                    let changed = store_panel_diffs(&mut stats.panel_values, (run, scope), diffs);
                    if !changed && !cleared {
                        continue;
                    }
                }
                backend_protocol::StreamEvent::Disconnected(error) => {
                    inner
                        .conversation
                        .card_stats
                        .panel_errors
                        .insert((run, scope), error);
                }
                _ => continue,
            }
            api.bump_ui_revision(&mut inner);
        }
    })
}
/// Store `diffs` as the list for `key` unless it equals the one held, which
/// keeps the held handle (and every cache keyed on it). Returns whether the
/// list changed.
fn store_panel_diffs(
    values: &mut HashMap<(RunId, server_contract::DiffScope), PanelDiffs>,
    key: (RunId, server_contract::DiffScope),
    diffs: Vec<backend_protocol::WorkingDiffEntry>,
) -> bool {
    if values.get(&key).is_some_and(|held| **held == diffs) {
        return false;
    }
    values.insert(key, Arc::new(diffs));
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_unchanged_panel_list_keeps_its_handle() {
        let key = (
            RunId::from_uuid(Uuid::from_u128(4)),
            server_contract::DiffScope::Session,
        );
        let entry = |path: &str| {
            serde_json::from_value::<backend_protocol::WorkingDiffEntry>(serde_json::json!({
                "path": path,
                "diff": {"change": "modified", "old_path": null, "new_path": null,
                    "old_content": "a", "new_content": "b", "content_omitted": false,
                    "additions": 1, "deletions": 1},
            }))
            .expect("an entry")
        };
        let mut values = HashMap::new();
        assert!(store_panel_diffs(&mut values, key, vec![entry("a.rs")]));
        let held = values[&key].clone();
        assert!(!store_panel_diffs(&mut values, key, vec![entry("a.rs")]));
        assert!(Arc::ptr_eq(&held, &values[&key]));
        assert!(store_panel_diffs(&mut values, key, vec![entry("b.rs")]));
        assert!(!Arc::ptr_eq(&held, &values[&key]));
    }
    #[test]
    fn visible_card_scopes_deduplicate_runs_and_release_independently() {
        let (api, _feeds) = SharedApiState::new();
        let run = RunId::from_uuid(Uuid::from_u128(4));
        api.set_card_stats_scope("inbox", Some(run));
        api.set_card_stats_scope("edge", Some(run));
        assert_eq!(api.card_stats_runs(), [run].into_iter().collect());
        api.set_card_stats_scope("inbox", None);
        assert_eq!(api.card_stats_runs().len(), 1);
        api.set_card_stats_scope("edge", None);
        assert!(api.card_stats_runs().is_empty());
        api.publish_card_stats(run, (12, 3), 2);
        assert_eq!(api.card_stats(run), (12, 3));
    }
}
