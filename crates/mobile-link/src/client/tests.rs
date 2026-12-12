//! The link against the fake desk. Time is paused, so deadlines and the
//! reconnect schedule run instantly and deterministically.
use super::testing::*;
use super::*;
use crate::{routes, Endpoint, HostKey};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn ticket_link(desk: &FakeDesk) -> Link {
    desk.link(&desk.offer().device_token)
}

async fn until(link: &Link, wanted: impl Fn(&LinkState) -> bool) -> LinkState {
    let mut states = link.states();
    let state = tokio::time::timeout(Duration::from_secs(600), states.wait_for(|s| wanted(s)))
        .await
        .expect("state reached in time")
        .expect("link alive");
    state.clone()
}

async fn connected(desk: &FakeDesk) -> Link {
    let link = ticket_link(desk);
    link.start();
    until(&link, |s| *s == LinkState::Connected).await;
    link
}

/// Yields until `condition` holds (desk tasks run on the same runtime).
async fn eventually(what: &str, condition: impl Fn() -> bool) {
    for _ in 0..10_000 {
        if condition() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("never happened: {what}");
}

#[tokio::test(start_paused = true)]
async fn connects_negotiates_and_answers_requests() {
    let desk = FakeDesk::new();
    let link = connected(&desk).await;
    let update = &desk.received("runtime.clientCapabilities.update")[0];
    assert_eq!(
        update.params,
        json!({"clientCapabilities": ["stream.message-parts.v1"], "apiGeneration": 1})
    );
    let status = link.request("status.get", json!({}), None).await.unwrap();
    assert_eq!(status["machineName"], "Desk");
    assert!(desk.received("status.get")[0].id.starts_with("rpc-"));
    link.stop();
    assert_eq!(link.state(), LinkState::Stopped);
}

#[tokio::test(start_paused = true)]
async fn a_request_waits_for_the_connection() {
    let desk = FakeDesk::new();
    let link = ticket_link(&desk);
    let call = tokio::spawn({
        let link = link.clone();
        async move { link.request("status.get", json!({}), None).await }
    });
    tokio::task::yield_now().await;
    link.start();
    assert_eq!(call.await.unwrap().unwrap()["machineName"], "Desk");
    link.stop();
}

#[tokio::test(start_paused = true)]
async fn rpc_errors_and_timeouts() {
    let desk = FakeDesk::new();
    desk.answer(|r| match r.method.as_str() {
        "slow" => vec![Answer::Silence],
        _ => default_answer(r),
    });
    let link = connected(&desk).await;
    let error = link.request("anything", json!({}), None).await.unwrap_err();
    assert!(
        matches!(&error, LinkError::Rpc(e) if e.code == "forbidden"),
        "{error:?}"
    );
    assert_eq!(
        link.request("slow", json!({}), Some(Duration::from_secs(3)))
            .await,
        Err(LinkError::Timeout)
    );
    // A timed-out call leaves the link usable.
    assert!(link.request("status.get", json!({}), None).await.is_ok());
    assert_eq!(link.state(), LinkState::Connected);
    link.stop();
}

#[tokio::test(start_paused = true)]
async fn router_calls_return_json_text_and_binary_replies() {
    let image: Vec<u8> = (0..2 * 1024 * 1024 + 123)
        .map(|i: usize| (i * 13) as u8)
        .collect();
    let served = image.clone();
    let desk = FakeDesk::new();
    desk.answer(move |r| {
        if r.method != "request" {
            return default_answer(r);
        }
        match r.params["path"].as_str().unwrap() {
            "/rpc/projects" => vec![ok(&r.id, json!({"status": 200, "body": {"projects": []}}))],
            "/rpc/tasks/t/status" => vec![ok(
                &r.id,
                json!({"status": 404, "contentType": "text/plain; charset=utf-8", "text": "Task not found"}),
            )],
            "/rpc/projects/p/binary-file" => {
                let chunks: Vec<&[u8]> = served.chunks(768 * 1024).collect();
                let count = chunks.len();
                let frames = chunks
                    .into_iter()
                    .enumerate()
                    .map(|(seq, chunk)| {
                        let mut header = json!({"id": r.id, "seq": seq, "final": seq == count - 1});
                        if seq == 0 {
                            header["ok"] = json!(true);
                            header["result"] = json!({"status": 200, "contentType": "image/png", "contentLength": served.len()});
                        }
                        let header = serde_json::to_vec(&header).unwrap();
                        let mut frame = vec![1];
                        frame.extend((header.len() as u32).to_be_bytes());
                        frame.extend(header);
                        frame.extend(chunk);
                        frame
                    })
                    .collect();
                vec![Answer::Binary(frames)]
            }
            _ => default_answer(r),
        }
    });
    let link = connected(&desk).await;
    assert_eq!(
        link.send(&RawRequest::route(&routes::PROJECTS, &[]), None)
            .await
            .unwrap(),
        RawResponse::Json {
            status: 200,
            body: json!({"projects": []})
        }
    );
    let text = link
        .send(
            &RawRequest::route(&routes::TASK_STATUS, &["t"]).body(&json!({"status": "cancelled"})),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        text,
        RawResponse::Text {
            status: 404,
            content_type: "text/plain; charset=utf-8".into(),
            text: "Task not found".into()
        }
    );
    let sent = &desk.received("request")[1].params;
    assert_eq!(sent["method"], "PATCH");
    assert_eq!(sent["body"], json!({"status": "cancelled"}));
    assert_eq!(
        link.send(
            &RawRequest::route(&routes::BINARY_FILE.project, &["p"]),
            None
        )
        .await
        .unwrap(),
        RawResponse::Binary {
            status: 200,
            content_type: "image/png".into(),
            data: image
        }
    );
    assert!(link.request("status.get", json!({}), None).await.is_ok());
    let forbidden = link
        .send(&RawRequest::route(&routes::CLI_STATUS, &[]), None)
        .await
        .unwrap_err();
    assert!(
        matches!(&forbidden, LinkError::Rpc(e) if e.code == "forbidden"),
        "{forbidden:?}"
    );
    link.stop();
}

#[tokio::test(start_paused = true)]
async fn uploads_travel_in_binary_frames() {
    let desk = FakeDesk::new();
    desk.answer(|r| match r.method.as_str() {
        "request" => vec![ok(
            &r.id,
            json!({"status": 200, "body": {"bytes": r.params["uploadedBytes"]}}),
        )],
        _ => default_answer(r),
    });
    let link = connected(&desk).await;
    let body: Vec<u8> = (0..1_700_000).map(|i: usize| i as u8).collect();
    let response = link
        .upload(
            &RawRequest::route(&routes::IMAGES_UPLOAD, &[]),
            "IMG.png",
            "image/png",
            &body,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        response,
        RawResponse::Json {
            status: 200,
            body: json!({"bytes": body.len()})
        }
    );
    let sent = &desk.received("request")[0].params;
    assert_eq!(sent["path"], "/rpc/images/upload");
    assert_eq!(
        sent["upload"],
        json!({"field": "image", "fileName": "IMG.png", "contentType": "image/png"})
    );
    assert_eq!(
        sent["uploadedSum"],
        json!(body.iter().map(|b| *b as u64).sum::<u64>())
    );
    let too_big = vec![0u8; 20 * 1024 * 1024 + 1];
    let refused = link
        .upload(
            &RawRequest::route(&routes::IMAGES_UPLOAD, &[]),
            "x",
            "image/png",
            &too_big,
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(refused, LinkError::RequestTooLarge);
    link.stop();
}

#[tokio::test(start_paused = true)]
async fn a_text_request_over_the_listener_limit_is_refused_locally() {
    let desk = FakeDesk::new();
    let link = connected(&desk).await;
    let huge = json!({"content": "x".repeat(900 * 1024)});
    let error = link
        .send(
            &RawRequest::route(&routes::FILE_WRITE.project, &["p"]).body(&huge),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(error, LinkError::RequestTooLarge);
    assert!(desk.received("request").is_empty());
    assert_eq!(link.state(), LinkState::Connected);
    link.stop();
}

#[tokio::test(start_paused = true)]
async fn the_link_reconnects_after_the_socket_drops() {
    let desk = FakeDesk::new();
    let link = connected(&desk).await;
    desk.push(Push::Close(1001));
    let waiting = until(&link, |s| matches!(s, LinkState::Waiting { .. })).await;
    assert_eq!(
        waiting,
        LinkState::Waiting {
            failures: 1,
            delay: Duration::from_millis(500)
        }
    );
    until(&link, |s| *s == LinkState::Connected).await;
    assert_eq!(desk.connects(), 2);
    link.stop();
}

#[tokio::test(start_paused = true)]
async fn refused_connections_back_off_and_report_why() {
    let desk = FakeDesk::new();
    desk.refuse_next(3);
    let link = ticket_link(&desk);
    let mut states = link.states();
    link.start();
    let mut delays = Vec::new();
    loop {
        states.changed().await.unwrap();
        let state = states.borrow_and_update().clone();
        match state {
            LinkState::Waiting { delay, .. } => {
                delays.push(delay);
                assert_eq!(
                    link.last_connect_failure().as_deref(),
                    Some("Connection refused")
                );
            }
            LinkState::Connected => break,
            _ => {}
        }
    }
    assert_eq!(delays, [500, 1000, 2000].map(Duration::from_millis));
    assert_eq!(link.last_connect_failure(), None);
    link.stop();
}

#[tokio::test(start_paused = true)]
async fn a_revoked_pairing_ends_in_auth_failed_after_three_rejections() {
    let desk = FakeDesk::new();
    desk.revoke();
    let link = ticket_link(&desk);
    let pending = tokio::spawn({
        let link = link.clone();
        async move {
            link.request("status.get", json!({}), Some(Duration::from_secs(600)))
                .await
        }
    });
    link.start();
    until(&link, |s| *s == LinkState::AuthFailed).await;
    assert_eq!(desk.connects(), 3);
    assert_eq!(pending.await.unwrap(), Err(LinkError::AuthFailed));
    let mut late = link.subscribe("/streams/tasks", || json!({}));
    assert_eq!(late.next().await, Some(Err(LinkError::AuthFailed)));
}

#[tokio::test(start_paused = true)]
async fn an_unauthorized_answer_ends_the_channel_as_a_rejection() {
    let desk = FakeDesk::new();
    desk.answer(|r| match r.method.as_str() {
        "status.get" => vec![err(&r.id, "unauthorized", "revoked")],
        _ => default_answer(r),
    });
    let link = connected(&desk).await;
    let error = link
        .request("status.get", json!({}), None)
        .await
        .unwrap_err();
    assert!(matches!(&error, LinkError::Rpc(e) if e.code == "unauthorized"));
    until(&link, |s| matches!(s, LinkState::Waiting { .. })).await;
    link.stop();
}

#[tokio::test(start_paused = true)]
async fn another_api_generation_is_terminal() {
    let desk = FakeDesk::new();
    desk.answer(|r| match r.method.as_str() {
        "runtime.clientCapabilities.update" => vec![Answer::Envelope(json!({
            "id": r.id, "ok": false,
            "error": {"code": "incompatible_api", "message": "generation", "data": {"apiGeneration": 2}}
        }))],
        _ => default_answer(r),
    });
    let link = ticket_link(&desk);
    link.start();
    until(&link, |s| *s == LinkState::Incompatible).await;
    assert_eq!(
        link.request("status.get", json!({}), None).await,
        Err(LinkError::IncompatibleApi)
    );
    assert_eq!(desk.connects(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_failed_negotiation_reconnects_without_publishing() {
    let desk = FakeDesk::new();
    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = attempts.clone();
    desk.answer(move |r| match r.method.as_str() {
        "runtime.clientCapabilities.update" if seen.fetch_add(1, Ordering::SeqCst) == 0 => {
            vec![err(&r.id, "runtime_busy", "busy")]
        }
        _ => default_answer(r),
    });
    let link = ticket_link(&desk);
    link.start();
    until(&link, |s| *s == LinkState::Connected).await;
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    link.stop();
}

#[tokio::test(start_paused = true)]
async fn a_wrong_host_key_is_a_rejection() {
    let desk = FakeDesk::new();
    let link = Link::new(
        LinkHost::direct(
            Endpoint::parse("ws://desk").unwrap(),
            HostKey::generate().public_key(),
        ),
        desk.offer().device_token.clone(),
        Arc::new(desk.clone()),
        LinkTiming::default(),
        LinkLimits::default(),
        tokio::runtime::Handle::current(),
    );
    link.start();
    until(&link, |s| *s == LinkState::AuthFailed).await;
}

#[tokio::test(start_paused = true)]
async fn stop_fails_pending_calls_and_is_final() {
    let desk = FakeDesk::new();
    desk.answer(|r| match r.method.as_str() {
        "slow" => vec![Answer::Silence],
        _ => default_answer(r),
    });
    let link = connected(&desk).await;
    let pending = tokio::spawn({
        let link = link.clone();
        async move { link.request("slow", json!({}), None).await }
    });
    eventually("slow sent", || !desk.received("slow").is_empty()).await;
    link.stop();
    assert_eq!(pending.await.unwrap(), Err(LinkError::Disconnected));
    assert_eq!(
        link.request("status.get", json!({}), None).await,
        Err(LinkError::Stopped)
    );
    link.start();
    assert_eq!(link.state(), LinkState::Stopped);
}

#[tokio::test(start_paused = true)]
async fn subscriptions_deliver_messages_and_join_parts() {
    let desk = FakeDesk::new();
    let link = connected(&desk).await;
    let mut subscription = link.subscribe("/streams/tasks", || json!({"projectId": "p"}));
    assert_eq!(subscription.next().await, Some(Ok(StreamEvent::Started)));
    let request = desk.received("subscribe")[0].clone();
    assert_eq!(
        request.params,
        json!({"stream": "/streams/tasks", "params": {"projectId": "p"}})
    );
    let id = format!("sub-{}", request.id);
    desk.push(Push::Text(streaming(
        &request.id,
        json!({"type": "message", "subscriptionId": id, "data": {"type": "finished"}}),
    )));
    assert_eq!(
        subscription.next().await,
        Some(Ok(StreamEvent::Message(json!({"type": "finished"}))))
    );
    let message = json!({"type": "json_patch", "payload": [{"op": "replace", "path": "/tasks", "value": {}}]}).to_string();
    let (a, b) = message.split_at(10);
    desk.push(Push::Text(streaming(
        &request.id,
        json!({"type": "part", "subscriptionId": id, "text": a, "final": false}),
    )));
    desk.push(Push::Text(streaming(
        &request.id,
        json!({"type": "part", "subscriptionId": id, "text": b, "final": true}),
    )));
    assert_eq!(
        subscription.next().await,
        Some(Ok(StreamEvent::Message(
            serde_json::from_str(&message).unwrap()
        )))
    );
    desk.push(Push::Text(
        json!({"id": request.id, "ok": true, "result": {"type": "end", "subscriptionId": id}}),
    ));
    assert_eq!(subscription.next().await, None);
    link.stop();
}

#[tokio::test(start_paused = true)]
async fn subscriptions_survive_reconnects_with_a_fresh_start() {
    let desk = FakeDesk::new();
    let link = connected(&desk).await;
    let view = Arc::new(Mutex::new("first"));
    let current = view.clone();
    let mut subscription = link.subscribe(
        "/streams/tasks",
        move || json!({"view": *current.lock().unwrap()}),
    );
    assert_eq!(subscription.next().await, Some(Ok(StreamEvent::Started)));
    *view.lock().unwrap() = "second";
    desk.push(Push::Close(1001));
    assert_eq!(subscription.next().await, Some(Ok(StreamEvent::Started)));
    let subscribes = desk.received("subscribe");
    assert_eq!(subscribes.len(), 2);
    assert_eq!(subscribes[1].params["params"], json!({"view": "second"}));
    link.stop();
    assert_eq!(subscription.next().await, Some(Err(LinkError::Stopped)));
}

#[tokio::test(start_paused = true)]
async fn a_slow_reader_starts_over_from_a_fresh_snapshot() {
    let desk = FakeDesk::new();
    let limits = LinkLimits {
        subscription_events: 3,
        ..LinkLimits::default()
    };
    let link = desk.link_with(&desk.offer().device_token, LinkTiming::default(), limits);
    link.start();
    until(&link, |s| *s == LinkState::Connected).await;
    let mut subscription = link.subscribe("/streams/tasks", || json!({}));
    eventually("subscribed", || !desk.received("subscribe").is_empty()).await;
    let request = desk.received("subscribe")[0].clone();
    let id = format!("sub-{}", request.id);
    for n in 0..5 {
        desk.push(Push::Text(streaming(
            &request.id,
            json!({"type": "message", "subscriptionId": id, "data": n}),
        )));
    }
    eventually("released", || {
        !desk.received("subscribe.unsubscribe").is_empty()
    })
    .await;
    assert_eq!(
        desk.received("subscribe.unsubscribe")[0].params,
        json!({"subscriptionId": id})
    );
    eventually("subscribed again", || desk.received("subscribe").len() == 2).await;
    assert_eq!(subscription.next().await, Some(Ok(StreamEvent::Started)));
    link.stop();
}

#[tokio::test(start_paused = true)]
async fn dropping_a_subscription_releases_it_on_the_host() {
    let desk = FakeDesk::new();
    let link = connected(&desk).await;
    let mut subscription = link.subscribe("/streams/tasks", || json!({}));
    assert_eq!(subscription.next().await, Some(Ok(StreamEvent::Started)));
    let id = format!("sub-{}", desk.received("subscribe")[0].id);
    drop(subscription);
    eventually("released", || {
        !desk.received("subscribe.unsubscribe").is_empty()
    })
    .await;
    assert_eq!(
        desk.received("subscribe.unsubscribe")[0].params,
        json!({"subscriptionId": id})
    );
    link.stop();
}

#[tokio::test(start_paused = true)]
async fn an_unanswered_liveness_probe_drops_the_connection() {
    let desk = FakeDesk::new();
    let link = connected(&desk).await;
    desk.answer(|r| match r.method.as_str() {
        "status.get" => vec![Answer::Silence],
        _ => default_answer(r),
    });
    until(&link, |s| matches!(s, LinkState::Waiting { .. })).await;
    // idle 20 s, then three probes of 8 s each.
    assert_eq!(desk.received("status.get").len(), 3);
    desk.answer(default_answer);
    until(&link, |s| *s == LinkState::Connected).await;
    link.stop();
}

#[tokio::test(start_paused = true)]
async fn an_answered_probe_keeps_the_connection() {
    let desk = FakeDesk::new();
    let link = connected(&desk).await;
    tokio::time::sleep(Duration::from_secs(65)).await;
    assert_eq!(link.state(), LinkState::Connected);
    assert_eq!(desk.received("status.get").len(), 3);
    link.stop();
}

#[tokio::test(start_paused = true)]
async fn returning_from_the_background_probes_at_once() {
    let desk = FakeDesk::new();
    let link = connected(&desk).await;
    desk.answer(|r| match r.method.as_str() {
        "status.get" => vec![Answer::Silence],
        _ => default_answer(r),
    });
    link.connection_may_have_changed();
    let waiting = until(&link, |s| matches!(s, LinkState::Waiting { .. }));
    tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("one 4 s probe decides");
    link.stop();
}

#[tokio::test(start_paused = true)]
async fn at_most_eight_router_calls_are_in_flight() {
    let desk = FakeDesk::new();
    desk.answer(|r| match r.method.as_str() {
        "request" => vec![Answer::Silence],
        _ => default_answer(r),
    });
    let link = connected(&desk).await;
    let calls: Vec<_> = (0..9)
        .map(|n| {
            let link = link.clone();
            tokio::spawn(async move {
                link.send(
                    &RawRequest::route(&routes::TASK_RUNS, &[&n.to_string()]),
                    None,
                )
                .await
            })
        })
        .collect();
    eventually("eight sent", || desk.received("request").len() == 8).await;
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert_eq!(desk.received("request").len(), 8);
    // Other methods do not wait for a slot.
    assert!(link.request("status.get", json!({}), None).await.is_ok());
    link.stop();
    for call in calls {
        assert!(call.await.unwrap().is_err());
    }
}

#[test]
fn the_reconnect_schedule() {
    let schedule = ReconnectSchedule::default();
    let delays: Vec<u64> = (1..=14)
        .map(|n| schedule.delay(n).as_millis() as u64)
        .collect();
    assert_eq!(
        delays,
        [
            500, 1000, 2000, 4000, 8000, 15000, 30000, 60000, 60000, 60000, 60000, 60000, 90000,
            90000
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn frames_on_the_wire_are_sealed_text_and_binary() {
    // The desk only ever sees what the responder opened, so a request that
    // reaches it proves the phone sealed it under the right keys and counters.
    let desk = FakeDesk::new();
    let link = connected(&desk).await;
    for n in 0..20 {
        link.request("status.get", json!({"n": n}), None)
            .await
            .unwrap();
    }
    assert_eq!(desk.received("status.get").len(), 20);
    link.stop();
}
