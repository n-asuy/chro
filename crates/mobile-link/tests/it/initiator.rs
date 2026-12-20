use base64::{engine::general_purpose::STANDARD, Engine};
use mobile_link::*;
use serde_json::{json, Value};

struct Desk {
    path: std::path::PathBuf,
    registry: Registry,
    host: HostKey,
    token: String,
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn desk() -> Desk {
    let path = std::env::temp_dir().join(format!("chro-initiator-{}", rand::random::<u64>()));
    let mut registry = Registry::open(&path).unwrap();
    let host = HostKey::generate();
    let offer = Offers::default()
        .issue(
            &mut registry,
            &host,
            "ws://localhost:6768",
            "Phone",
            &Scope::ALL,
            1,
            false,
        )
        .unwrap();
    Desk {
        path,
        registry,
        host,
        token: offer.offer.device_token,
    }
}

fn initiator(desk: &Desk) -> Initiator {
    Initiator::new(
        Context::direct(),
        desk.host.public_key(),
        desk.token.clone(),
        [7; 32],
        [2; 32],
    )
}

fn text(actions: &[Action]) -> String {
    match &actions[0] {
        Action::Send(WireMessage::Text(s)) => s.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn hello_is_the_exact_contract() {
    let desk = desk();
    let phone = initiator(&desk);
    let expected = format!(
        r#"{{"type":"e2ee_hello","v":4,"clientPublicKeyB64":"{}","clientNonceB64":"{}","capabilities":{{"framing":[2],"payloadKinds":["text","binary"]}},"context":{{"protocol":"chro-mobile-e2ee","initiator":"mobile","responder":"desktop","transport":"direct"}}}}"#,
        STANDARD.encode(HostKey::from_secret([7; 32]).public_key()),
        STANDARD.encode([2; 32]),
    );
    assert_eq!(phone.hello(), expected);
}

#[test]
fn full_handshake_with_the_responder_opens_a_session_both_ways() {
    let mut desk = desk();
    let mut phone = initiator(&desk);
    let mut server = Responder::new(desk.host.clone(), Context::direct(), 0);
    let ready = text(&server.receive(WireMessage::Text(phone.hello()), 1, &mut desk.registry));
    let auth = phone.receive_ready(&ready).unwrap();
    let authenticated = text(&server.receive(WireMessage::Text(auth), 2, &mut desk.registry));
    let mut framer = phone.receive_authenticated(&authenticated).unwrap();
    assert_eq!(framer.version(), Version::V4);
    assert!(server.credential().is_some());

    let sealed = framer.seal(Kind::Text, b"{\"id\":\"rpc-1\"}").unwrap();
    let delivered = server.receive(
        WireMessage::Text(STANDARD.encode(sealed)),
        3,
        &mut desk.registry,
    );
    assert_eq!(
        delivered,
        vec![Action::Payload {
            kind: Kind::Text,
            bytes: b"{\"id\":\"rpc-1\"}".to_vec()
        }]
    );
    let WireMessage::Binary(reply) = server.send(Kind::Binary, b"chunk").unwrap() else {
        panic!("binary frames travel as binary messages")
    };
    assert_eq!(framer.open(Kind::Binary, &reply).unwrap(), b"chunk");
}

/// Forward secrecy: every connection gets a desktop key of its own, so the
/// same phone key and nonce still open different sessions, and the pinned
/// static key alone derives none of them.
#[test]
fn each_connection_is_keyed_by_a_fresh_desktop_key() {
    let mut desk = desk();
    let mut sessions = Vec::new();
    for at in [1, 2] {
        let mut phone = initiator(&desk);
        let mut server = Responder::new(desk.host.clone(), Context::direct(), 0);
        let ready = text(&server.receive(WireMessage::Text(phone.hello()), at, &mut desk.registry));
        let ready: Value = serde_json::from_str(&ready).unwrap();
        assert_eq!(ready["v"], 4);
        assert_eq!(
            ready["desktopPublicKeyB64"],
            STANDARD.encode(desk.host.public_key())
        );
        let auth = phone.receive_ready(&ready.to_string()).unwrap();
        let authenticated = text(&server.receive(WireMessage::Text(auth), at, &mut desk.registry));
        let mut framer = phone.receive_authenticated(&authenticated).unwrap();
        let frame = framer.seal(Kind::Text, b"{}").unwrap();
        sessions.push((ready["desktopEphemeralKeyB64"].clone(), frame));
    }
    assert_ne!(
        sessions[0].0, sessions[1].0,
        "a fresh desktop key per connection"
    );
    assert_ne!(sessions[0].1, sessions[1].1);
}

#[test]
fn ready_must_carry_the_pinned_key() {
    let mut desk = desk();
    let mut phone = Initiator::new(
        Context::direct(),
        HostKey::generate().public_key(),
        desk.token.clone(),
        [7; 32],
        [2; 32],
    );
    let mut server = Responder::new(desk.host.clone(), Context::direct(), 0);
    let ready = text(&server.receive(WireMessage::Text(phone.hello()), 1, &mut desk.registry));
    assert_eq!(
        phone.receive_ready(&ready).unwrap_err(),
        HandshakeError::HostKeyMismatch
    );
}

#[test]
fn ready_rejections() {
    let mut desk = desk();
    let phone = initiator(&desk);
    let mut server = Responder::new(desk.host.clone(), Context::direct(), 0);
    let good: Value = serde_json::from_str(&text(&server.receive(
        WireMessage::Text(phone.hello()),
        1,
        &mut desk.registry,
    )))
    .unwrap();
    let mut cases = vec![json!(null), json!([]), json!({})];
    for key in good.as_object().unwrap().keys() {
        let mut v = good.clone();
        v.as_object_mut().unwrap().remove(key);
        cases.push(v);
    }
    for (path, value) in [
        (vec!["extra"], json!(0)),
        (vec!["type"], json!("e2ee_hello")),
        (vec!["v"], json!(1)),
        (vec!["v"], json!(2)),
        (vec!["v"], json!(3)),
        (vec!["v"], json!(4.0)),
        (
            vec!["desktopEphemeralKeyB64"],
            json!(STANDARD.encode([0; 32])),
        ),
        (vec!["desktopEphemeralKeyB64"], json!("AAAA")),
        (vec!["clientNonceB64"], json!(STANDARD.encode([3; 32]))),
        (vec!["desktopNonceB64"], json!("AAAA")),
        (vec!["selection", "framing"], json!([2])),
        (vec!["selection", "payloadKinds"], json!(["binary", "text"])),
        (vec!["context", "transport"], json!("relay")),
        (vec!["context", "extra"], json!("x")),
    ] {
        let mut v = good.clone();
        let mut p = &mut v;
        for k in &path[..path.len() - 1] {
            p = &mut p[*k];
        }
        p[path[path.len() - 1]] = value;
        cases.push(v);
    }
    for case in cases {
        let mut phone = initiator(&desk);
        assert!(
            matches!(
                phone.receive_ready(&case.to_string()),
                Err(HandshakeError::InvalidReady(_))
            ),
            "accepted {case}"
        );
    }
    let mut phone = initiator(&desk);
    assert!(matches!(
        phone.receive_ready("not json"),
        Err(HandshakeError::InvalidReady(_))
    ));
}

#[test]
fn plaintext_error_instead_of_ready_is_a_rejection_with_its_code() {
    let desk = desk();
    let mut phone = initiator(&desk);
    assert_eq!(
        phone
            .receive_ready(r#"{"type":"e2ee_error","error":{"code":"unauthorized"}}"#)
            .unwrap_err(),
        HandshakeError::Rejected("unauthorized".into())
    );
}

#[test]
fn sealed_error_is_a_rejection_with_its_code() {
    let mut desk = desk();
    let mut phone = Initiator::new(
        Context::direct(),
        desk.host.public_key(),
        "not-a-paired-token".into(),
        [7; 32],
        [2; 32],
    );
    let mut server = Responder::new(desk.host.clone(), Context::direct(), 0);
    let ready = text(&server.receive(WireMessage::Text(phone.hello()), 1, &mut desk.registry));
    let auth = phone.receive_ready(&ready).unwrap();
    let refused = text(&server.receive(WireMessage::Text(auth), 2, &mut desk.registry));
    assert_eq!(
        phone.receive_authenticated(&refused).unwrap_err(),
        HandshakeError::Rejected("unauthorized".into())
    );
}

#[test]
fn authenticated_must_bind_our_transcript_and_be_counter_zero() {
    let mut desk = desk();
    let mut phone = initiator(&desk);
    let mut server = Responder::new(desk.host.clone(), Context::direct(), 0);
    let ready = text(&server.receive(WireMessage::Text(phone.hello()), 1, &mut desk.registry));
    let ready_json: Value = serde_json::from_str(&ready).unwrap();
    phone.receive_ready(&ready).unwrap();
    let dp: [u8; 32] = STANDARD
        .decode(ready_json["desktopPublicKeyB64"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let dn: [u8; 32] = STANDARD
        .decode(ready_json["desktopNonceB64"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let de: [u8; 32] = STANDARD
        .decode(ready_json["desktopEphemeralKeyB64"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let client = HostKey::from_secret([7; 32]);
    let keys = SessionKeys::derive(
        Version::V4,
        &[
            client.shared(Version::V4, dp).unwrap(),
            client.shared(Version::V4, de).unwrap(),
        ]
        .concat(),
        &[2; 32],
        &dn,
        &transcript(
            Version::V4,
            &Context::direct(),
            &client.public_key(),
            &[2; 32],
            &dp,
            Some(&de),
            &dn,
        ),
    );
    let sealed = |counter: u64, body: Value| {
        STANDARD.encode(
            keys.seal_at(1, Kind::Text, counter, body.to_string().as_bytes())
                .unwrap(),
        )
    };
    let good = json!({"type":"e2ee_authenticated","v":4,"transcriptHashB64":STANDARD.encode(keys.transcript_hash)});
    for bad in [
        sealed(
            0,
            json!({"type":"e2ee_authenticated","v":4,"transcriptHashB64":STANDARD.encode([9; 32])}),
        ),
        sealed(
            0,
            json!({"type":"e2ee_authenticated","v":2,"transcriptHashB64":STANDARD.encode(keys.transcript_hash)}),
        ),
        sealed(
            0,
            json!({"type":"e2ee_authenticated","v":4,"transcriptHashB64":STANDARD.encode(keys.transcript_hash),"extra":1}),
        ),
        sealed(1, good.clone()),
        "not base64".to_owned(),
    ] {
        let mut attempt = initiator(&desk);
        attempt.receive_ready(&ready).unwrap();
        assert!(
            matches!(
                attempt.receive_authenticated(&bad),
                Err(HandshakeError::InvalidAuthenticated(_))
            ),
            "accepted {bad}"
        );
    }
    assert!(phone.receive_authenticated(&sealed(0, good)).is_ok());
}

#[test]
fn authenticated_before_ready_is_rejected() {
    let desk = desk();
    let phone = initiator(&desk);
    assert!(matches!(
        phone.receive_authenticated("AAAA"),
        Err(HandshakeError::InvalidAuthenticated(_))
    ));
}
