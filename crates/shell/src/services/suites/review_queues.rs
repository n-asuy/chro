//! Review refreshes, actions, subscriptions and the live run diff.

use super::*;

#[test]
fn review_refreshes_coalesce_and_stale_results_cannot_replace_latest() {
    let (api, _feeds) = SharedApiState::new();
    let scope = backend_protocol::GitScope::Project(ProjectId::from_uuid(Uuid::new_v4()));
    let stale = api.request_review_refresh(scope, crate::review_state::RefreshTrigger::User);
    let latest = api.request_review_refresh(scope, crate::review_state::RefreshTrigger::User);
    assert!(latest > stale);
    assert_eq!(api.drain_review_refreshes(), vec![(scope, latest)]);
    assert!(api.drain_review_refreshes().is_empty());

    api.publish_review_refresh(scope, stale, Ok(ReviewSnapshot::default()));
    assert!(matches!(
        api.inner
            .lock()
            .unwrap()
            .integrations
            .review_store
            .state(scope)
            .map(|state| state.load_state),
        Some(crate::review_state::ReviewLoadState::Loading)
    ));
    api.publish_review_refresh(scope, latest, Ok(ReviewSnapshot::default()));
    assert!(matches!(
        api.inner
            .lock()
            .unwrap()
            .integrations
            .review_store
            .state(scope)
            .map(|state| state.load_state),
        Some(crate::review_state::ReviewLoadState::Ready)
    ));
}

#[test]
fn review_actions_are_single_flight_per_scope() {
    let (api, mut feeds) = SharedApiState::new();
    let scope = backend_protocol::GitScope::Run(RunId::from_uuid(Uuid::new_v4()));
    assert!(api.request_review_action(scope, ReviewAction::Push));
    assert!(!api.request_review_action(scope, ReviewAction::Pull));
    assert_eq!(api.drain_review_actions().len(), 1);

    api.publish_review_action_result(scope, ReviewOperation::Push, Ok(()));
    let first = feeds.take().expect("action result revises feed");
    assert_eq!(
        first.workspace.reviews.keys().copied().collect::<Vec<_>>(),
        [scope],
        "the feed carries the repository the operation changed"
    );
    assert_eq!(
        first.review_action_results,
        vec![ReviewActionResult {
            scope,
            operation: ReviewOperation::Push,
            result: Ok(()),
        }]
    );
    assert!(api.request_review_action(scope, ReviewAction::Pull));
    let second = feeds.take().unwrap();
    assert!(second.review_action_results.is_empty());
    assert!(
        second.workspace.reviews.contains_key(&scope),
        "starting the next operation changes the repository again"
    );
    api.publish_task_runs_loading(TaskId::from_uuid(Uuid::new_v4()));
    let third = feeds.take().unwrap();
    assert!(
        third.workspace.is_empty(),
        "a session change carries no workspace data"
    );
}

#[test]
fn review_subscription_changes_are_idempotent_and_one_shot() {
    let (api, _feeds) = SharedApiState::new();
    let scope = backend_protocol::GitScope::Project(ProjectId::from_uuid(Uuid::new_v4()));
    assert_eq!(api.take_review_subscription_change(), None);

    api.set_review_subscription(Some(scope));
    api.set_review_subscription(Some(scope));
    assert_eq!(api.take_review_subscription_change(), Some(Some(scope)));
    assert_eq!(api.take_review_subscription_change(), None);

    api.set_review_subscription(None);
    assert_eq!(api.take_review_subscription_change(), Some(None));
    assert_eq!(api.take_review_subscription_change(), None);

    let run_id = RunId::from_uuid(Uuid::new_v4());
    api.set_run_diff_subscription(Some(run_id));
    api.set_run_diff_subscription(Some(run_id));
    assert_eq!(api.take_run_diff_subscription_change(), Some(Some(run_id)));
    assert_eq!(api.take_run_diff_subscription_change(), None);
    api.set_run_diff_subscription(None);
    assert_eq!(api.take_run_diff_subscription_change(), Some(None));
}

#[test]
fn run_live_diff_feed_retains_data_on_disconnect_and_recovers() {
    let (api, _feeds) = SharedApiState::new();
    let run_id = RunId::from_uuid(Uuid::new_v4());
    let scope = backend_protocol::GitScope::Run(run_id);
    api.publish_run_diff_loading(run_id);
    let diff = backend_protocol::WorkingDiffEntry {
        path: "src/lib.rs".into(),
        diff: backend_protocol::Diff {
            change: backend_protocol::DiffChangeKind::Modified,
            old_path: Some("src/lib.rs".into()),
            new_path: Some("src/lib.rs".into()),
            old_content: Some("old".into()),
            new_content: Some("new".into()),
            content_omitted: false,
            additions: Some(1),
            deletions: Some(1),
            is_binary: false,
            content_signature: None,
        },
    };
    api.publish_run_diff(run_id, vec![diff.clone()]);
    api.publish_run_diff_disconnected(run_id, Some("offline".into()));
    {
        let inner = api.inner.lock().unwrap();
        let state = inner.integrations.review_store.state(scope).unwrap();
        assert_eq!(state.live_run_diffs, vec![diff]);
        assert_eq!(state.live_diff_error.as_deref(), Some("offline"));
    }
    api.publish_run_diff(run_id, Vec::new());
    let inner = api.inner.lock().unwrap();
    let state = inner.integrations.review_store.state(scope).unwrap();
    assert_eq!(
        state.live_diff_state,
        crate::review_state::ReviewLiveDiffState::Connected
    );
    assert!(state.live_run_diffs.is_empty());
    assert_eq!(state.live_diff_error, None);
}

#[test]
fn hidden_review_diffs_reload_every_ten_seconds_and_shown_ones_on_every_refresh() {
    use ui_core::host::Tick;
    let (api, _feeds) = SharedApiState::new();
    let scope = backend_protocol::GitScope::Run(RunId::from_uuid(Uuid::new_v4()));
    let start = Tick(1_000_000);
    let after = |seconds| start.saturating_add(std::time::Duration::from_secs(seconds));
    assert!(
        api.claim_review_diffs(scope, start),
        "the first refresh loads them"
    );
    assert!(!api.claim_review_diffs(scope, after(9)));
    assert!(api.claim_review_diffs(scope, after(10)));
    assert!(!api.claim_review_diffs(scope, after(11)));

    api.set_review_subscription(Some(scope));
    api.drain_review_refreshes();
    api.set_review_diffs_visible(true);
    assert_eq!(
        api.drain_review_refreshes().len(),
        1,
        "showing the diffs refreshes them at once"
    );
    assert!(api.claim_review_diffs(scope, after(12)));
    assert!(api.claim_review_diffs(scope, after(12)));

    api.set_review_diffs_visible(false);
    assert!(api.drain_review_refreshes().is_empty());
    assert!(!api.claim_review_diffs(scope, after(13)));
}
