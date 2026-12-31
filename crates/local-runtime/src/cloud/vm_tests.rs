use super::*;
use axum::{
    body::Bytes,
    http::{StatusCode, Uri},
    Json, Router,
};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

type Script = Vec<(String, Value, u16, Value)>;

async fn mock(script: impl FnOnce(&str) -> Script) -> (CloudClient, impl FnOnce()) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let calls = Arc::new(Mutex::new(VecDeque::from(script(&url))));
    let queue = calls.clone();
    let router = Router::new().fallback(move |method: Method, uri: Uri, bytes: Bytes| {
        let next = queue
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected request");
        async move {
            let body = if bytes.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&bytes).unwrap()
            };
            assert_eq!((format!("{method} {uri}"), body), (next.0, next.1));
            (StatusCode::from_u16(next.2).unwrap(), Json(next.3))
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = CloudClient::from_credentials(
        CloudSettings {
            control_plane_url: url.clone(),
            audience: "test".into(),
            transfer_url: url,
        },
        "test-token".into(),
    )
    .unwrap();
    (client, move || {
        server.abort();
        assert!(calls.lock().unwrap().is_empty());
    })
}

#[tokio::test]
async fn wake_and_poll_keep_the_session_binding() {
    let session = json!({"session_id":"a/b"});
    let (client, done) = mock(|endpoint| {
        vec![
            (
                "POST /v1/instances".into(),
                session.clone(),
                200,
                json!({"session_id":"a/b","id":"vm","state":"sleeping","endpoint":null}),
            ),
            (
                "POST /v1/instances/vm/wake".into(),
                session,
                200,
                json!({"session_id":"a/b","id":"vm","state":"starting"}),
            ),
            (
                "GET /v1/instances/vm?session_id=a%2Fb".into(),
                Value::Null,
                200,
                json!({"session_id":"a/b","id":"vm","state":"ready","endpoint":endpoint}),
            ),
            ("GET /health".into(), Value::Null, 200, json!({})),
        ]
    })
    .await;
    assert_eq!(client.instance("a/b").await.unwrap().size, "medium");
    done();
}

#[tokio::test]
async fn never_follow_a_changed_binding_or_an_invalid_ready_endpoint() {
    for (reply, reason) in [
        (
            json!({"session_id":"s","id":"other","state":"starting"}),
            "another instance",
        ),
        (
            json!({"session_id":"other","id":"vm","state":"starting"}),
            "another session",
        ),
        (
            json!({"session_id":"s","id":"vm","state":"ready","endpoint":null}),
            "endpoint",
        ),
    ] {
        let (client, done) = mock(|_| {
            vec![
                (
                    "POST /v1/instances".into(),
                    json!({"session_id":"s"}),
                    200,
                    json!({"session_id":"s","id":"vm","state":"sleeping"}),
                ),
                (
                    "POST /v1/instances/vm/wake".into(),
                    json!({"session_id":"s"}),
                    200,
                    reply,
                ),
            ]
        })
        .await;
        assert!(client
            .instance("s")
            .await
            .unwrap_err()
            .to_string()
            .contains(reason));
        done();
    }
}

#[tokio::test]
async fn management_reads_never_wake_and_writes_target_one_vm() {
    let vm =
        json!({"id":"vm","session_ids":["a","b"],"state":"sleeping","revision":9,"endpoint":null});
    let (client, done) = mock(|_| {
        vec![
            (
                "GET /v1/instances".into(),
                Value::Null,
                200,
                json!({"instance":null}),
            ),
            (
                "GET /v1/instances".into(),
                Value::Null,
                200,
                json!({"instances":[vm]}),
            ),
            (
                "GET /v1/instances".into(),
                Value::Null,
                200,
                json!({"instance":vm}),
            ),
            (
                "POST /v1/instances/vm/wake".into(),
                json!({}),
                200,
                json!({"id":"vm","state":"starting"}),
            ),
            (
                "POST /v1/instances/vm/resize".into(),
                json!({"size":"large","revision":9}),
                200,
                vm.clone(),
            ),
            (
                "POST /v1/instances/vm/sleep".into(),
                json!({"scope":"instance","revision":9}),
                200,
                vm,
            ),
            (
                "DELETE /v1/instances/vm/sessions/a".into(),
                Value::Null,
                204,
                Value::Null,
            ),
            (
                "DELETE /v1/instances/vm".into(),
                json!({"scope":"instance","revision":10}),
                204,
                Value::Null,
            ),
        ]
    })
    .await;
    assert!(client.vm_summary().await.unwrap().is_none());
    for _ in 0..2 {
        let vm = client.vm_summary().await.unwrap().unwrap();
        assert_eq!(vm.session_ids, ["a", "b"]);
        assert!(vm.endpoint.is_empty());
    }
    client.wake_vm("vm").await.unwrap();
    client.resize_vm("vm", "large", 9).await.unwrap();
    client.sleep_vm("vm", 9).await.unwrap();
    client.detach_session("vm", "a").await.unwrap();
    client.reset_vm("vm", 10).await.unwrap();
    done();
}

#[tokio::test]
async fn missing_mapping_and_monthly_limit_are_distinct() {
    let (client, done) = mock(|_| {
        vec![
            ("GET /v1/instances".into(), Value::Null, 404, Value::Null),
            (
                "POST /v1/instances/vm/wake".into(),
                json!({}),
                409,
                json!({"reason":"monthly limit"}),
            ),
        ]
    })
    .await;
    assert!(client
        .vm_summary()
        .await
        .unwrap_err()
        .to_string()
        .contains("404"));
    let reason = client.wake_vm("vm").await.unwrap_err().to_string();
    assert!(reason.contains("409") && reason.contains("monthly limit"));
    done();
}
