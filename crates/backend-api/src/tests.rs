//! Characterization of the live, local-future client without the shell.
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use ui_core::host::{
    FeedFrame, Handle, HostError, HostFuture, HostStream, Method, Request, Response, Transport,
};

use crate::Backend;

struct Fixture {
    requests: RefCell<Vec<Request>>,
    reply: Response,
    pending: bool,
}

impl Fixture {
    fn new(status: u16, body: &str) -> Rc<Self> {
        Rc::new(Self {
            requests: RefCell::default(),
            pending: false,
            reply: Response {
                status,
                content_type: Some("application/json".into()),
                revision: None,
                body: body.as_bytes().to_vec(),
            },
        })
    }
}

impl Transport for Fixture {
    fn request(&self, request: Request) -> HostFuture<Response> {
        self.requests.borrow_mut().push(request);
        if self.pending {
            return Box::pin(std::future::pending());
        }
        let response = self.reply.clone();
        Box::pin(async move { Ok(response) })
    }
    fn subscribe(&self, _: String) -> HostFuture<HostStream<FeedFrame>> {
        Box::pin(async { Err(HostError::Unsupported) })
    }
    fn send(&self, _: Handle, _: FeedFrame) -> HostFuture<()> {
        Box::pin(async { Err(HostError::Unsupported) })
    }
    fn connect(&self, _: String) -> HostFuture<(Handle, HostStream<FeedFrame>)> {
        Box::pin(async { Err(HostError::Unsupported) })
    }
    fn asset(&self, _: String) -> HostFuture<Response> {
        Box::pin(async { Err(HostError::Unsupported) })
    }
    fn submit_feedback(&self, _: serde_json::Value) -> HostFuture<Response> {
        Box::pin(async { Err(HostError::Unsupported) })
    }
}

#[test]
fn revision_write_uses_the_live_route_and_retains_both_revisions() {
    let mut runtime = crate::test_support::TestRuntime::new();
    let fixture = Fixture::new(
        200,
        r#"{"database":"db","previous_revision":"before","revision":"after","future":true}"#,
    );
    let client = Backend::new(fixture.clone());
    let result =
        runtime
            .pool
            .run_until(client.write_ui_state(
                &serde_json::from_value(serde_json::json!({"draft": null})).unwrap(),
            ))
            .unwrap();
    assert_eq!(
        (
            result.database.as_str(),
            result.previous_revision.as_str(),
            result.revision.as_str()
        ),
        ("db", "before", "after")
    );
    let requests = fixture.requests.borrow();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, Method::Put);
    assert_eq!(
        requests[0].path_and_query,
        "/rpc/ui-state?response=revision"
    );
    assert_eq!(
        requests[0].content_type.as_deref(),
        Some("application/json")
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&requests[0].body).unwrap(),
        serde_json::json!({"draft": null})
    );
}

#[test]
fn conditional_read_keeps_not_modified_distinct_from_empty_state() {
    let mut runtime = crate::test_support::TestRuntime::new();
    let fixture = Fixture::new(304, "");
    let client = Backend::new(fixture.clone());
    assert!(runtime
        .pool
        .run_until(client.read_ui_state(Some("r 1&2")))
        .unwrap()
        .is_none());
    assert_eq!(
        fixture.requests.borrow()[0].path_and_query,
        "/rpc/ui-state?known_revision=r+1%262"
    );
}

#[test]
fn read_deadlines_use_the_installed_host_clock() {
    let mut runtime = crate::test_support::TestRuntime::new();
    let mut fixture = Fixture::new(200, "");
    Rc::get_mut(&mut fixture).unwrap().pending = true;
    let client = Backend::new(fixture);
    let outcome = Rc::new(RefCell::new(None));
    let result = outcome.clone();
    crate::rt::spawn(async move {
        *result.borrow_mut() = Some(client.health().await);
    });
    runtime.settle();
    runtime.advance(Duration::from_secs(9));
    assert!(outcome.borrow().is_none());
    runtime.advance(Duration::from_secs(1));
    let error = outcome
        .borrow_mut()
        .take()
        .expect("request completed at deadline")
        .unwrap_err();
    assert!(format!("{error:#}").contains("operation timed out"));
}

#[test]
fn a_refused_git_operation_carries_the_failure_the_server_named() {
    let mut runtime = crate::test_support::TestRuntime::new();
    let fixture = Fixture::new(
        409,
        r#"{"error":{"message":"worktree has uncommitted changes: a.rs","git":"worktree_dirty"}}"#,
    );
    let client = Backend::new(fixture);
    let error = runtime
        .pool
        .run_until(client.merge_run(
            backend_protocol::RunId::from_uuid(uuid::Uuid::from_u128(1)),
            &backend_protocol::MergeTaskRunRequest::default(),
        ))
        .unwrap_err();
    assert_eq!(
        crate::backend::refusal(&error),
        Some(crate::backend::Refusal {
            detail: "worktree has uncommitted changes: a.rs",
            git: Some(backend_protocol::GitFailure::WorktreeDirty),
        })
    );
    assert_eq!(
        error.to_string(),
        "run merge failed: 409 Conflict: worktree has uncommitted changes: a.rs"
    );
}

#[test]
fn a_plain_refusal_names_no_git_failure() {
    let mut runtime = crate::test_support::TestRuntime::new();
    let client = Backend::new(Fixture::new(400, "bad request: invalid"));
    let error = runtime
        .pool
        .run_until(client.merge_run(
            backend_protocol::RunId::from_uuid(uuid::Uuid::from_u128(1)),
            &backend_protocol::MergeTaskRunRequest::default(),
        ))
        .unwrap_err();
    assert_eq!(
        crate::backend::refusal(&error),
        Some(crate::backend::Refusal {
            detail: "bad request: invalid",
            git: None,
        })
    );
    assert_eq!(
        error.to_string(),
        "run merge failed: 400 Bad Request: bad request: invalid"
    );
}
