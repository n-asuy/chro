use base64::{engine::general_purpose::STANDARD, Engine};
use mobile_link::*;
use serde_json::Value;
fn bytes(v: &Value, k: &str) -> Vec<u8> {
    let s = v[k].as_str().unwrap();
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}
fn arr(v: &Value, k: &str) -> [u8; 32] {
    bytes(v, k).try_into().unwrap()
}
fn context(v: &Value) -> Context {
    Context::new(
        v["context"]["transport"].as_str().unwrap(),
        v["context"]["relayHostId"].as_str().map(str::to_owned),
    )
    .unwrap()
}
fn check(v: &Value, shared: [u8; 32]) -> SessionKeys {
    let tr = transcript(
        Version::V2,
        &context(v),
        &arr(v, "clientPublicKeyHex"),
        &arr(v, "clientNonceHex"),
        &arr(v, "desktopPublicKeyHex"),
        None,
        &arr(v, "desktopNonceHex"),
    );
    if v.get("transcriptHex").is_some() {
        assert_eq!(tr, bytes(v, "transcriptHex"));
        assert_eq!(tr.len() as u64, v["transcriptLength"].as_u64().unwrap());
    }
    let k = SessionKeys::derive(
        Version::V2,
        &shared,
        &arr(v, "clientNonceHex"),
        &arr(v, "desktopNonceHex"),
        &tr,
    );
    assert_eq!(k.transcript_hash, arr(v, "transcriptHashHex"));
    assert_eq!(k.mobile_to_desktop, arr(v, "mobileToDesktopKeyHex"));
    assert_eq!(k.desktop_to_mobile, arr(v, "desktopToMobileKeyHex"));
    assert_eq!(k.session_id, arr(v, "sessionIdHex"));
    k
}
#[test]
fn every_vector() {
    let v: Value =
        serde_json::from_str(include_str!("../../testdata/e2ee-v2-vectors.json")).unwrap();
    assert_eq!(v["labels"]["protocol"], PROTOCOL);
    assert_eq!(
        v["labels"]["transcriptDomain"],
        Version::V2.transcript_domain()
    );
    assert_eq!(v["labels"]["salt"], Version::V2.salt_label());
    assert_eq!(v["labels"]["session"], Version::V2.session_label());
    for x in v["keySchedule"].as_array().unwrap() {
        check(x, arr(x, "sharedHex"));
    }
    let x = &v["endToEnd"];
    let client = HostKey::from_secret(arr(x, "clientSecretKeyHex"));
    let host = HostKey::from_secret(arr(x, "desktopSecretKeyHex"));
    assert_eq!(client.public_key(), arr(x, "clientPublicKeyHex"));
    assert_eq!(host.public_key(), arr(x, "desktopPublicKeyHex"));
    let shared = host.shared(Version::V2, client.public_key()).unwrap();
    assert_eq!(shared, arr(x, "sharedHex"));
    assert_eq!(
        client.shared(Version::V2, host.public_key()).unwrap(),
        shared
    );
    let k = check(x, shared);
    for f in x["frames"].as_array().unwrap() {
        let d = f["direction"].as_u64().unwrap() as u8;
        let kind = Kind::try_from(f["kind"].as_u64().unwrap() as u8).unwrap();
        let c = f["counter"].as_u64().unwrap();
        let p = if let Some(s) = f["payloadUtf8"].as_str() {
            s.as_bytes().to_vec()
        } else {
            bytes(f, "payloadHex")
        };
        let frame = k.seal_at(d, kind, c, &p).unwrap();
        assert_eq!(frame, bytes(f, "frameHex"));
        if let Some(s) = f["frameB64"].as_str() {
            assert_eq!(STANDARD.encode(&frame), s);
        }
        assert_eq!(k.open_at(d, kind, c, &frame).unwrap(), p);
        assert_eq!(
            frame.len() - p.len(),
            v["frameOverheadBytes"].as_u64().unwrap() as usize
        );
    }
    let n = &v["nonce"];
    assert_eq!(
        nonce(
            Version::V2,
            &arr(n, "sessionIdHex"),
            n["direction"].as_u64().unwrap() as u8,
            Kind::try_from(n["kind"].as_u64().unwrap() as u8).unwrap(),
            n["counter"].as_u64().unwrap()
        ),
        bytes(n, "nonceHex").as_slice()
    );
}
#[test]
fn framing_rejects() {
    let k = SessionKeys::derive(Version::V2, &[5; 32], &[2; 32], &[4; 32], b"transcript");
    let f = k.seal_at(0, Kind::Text, 0, b"hello").unwrap();
    let mut rx = Framer::responder(k.clone());
    assert_eq!(rx.open(Kind::Text, &f).unwrap(), b"hello");
    assert!(rx.open(Kind::Text, &f).is_err());
    for (d, kind, c) in [(0, Kind::Text, 2), (1, Kind::Text, 1), (0, Kind::Binary, 1)] {
        let f = k.seal_at(d, kind, c, b"x").unwrap();
        assert!(rx.open(Kind::Text, &f).is_err());
    }
    let foreign = SessionKeys::derive(Version::V2, &[6; 32], &[2; 32], &[4; 32], b"other")
        .seal_at(0, Kind::Text, 1, b"x")
        .unwrap();
    assert!(rx.open(Kind::Text, &foreign).is_err());
    let mut bad = k.seal_at(0, Kind::Text, 1, b"x").unwrap();
    bad[30] ^= 1;
    assert!(rx.open(Kind::Text, &bad).is_err());
    assert_eq!(
        rx.open(Kind::Binary, &k.seal_at(0, Kind::Binary, 1, b"ok").unwrap())
            .unwrap(),
        b"ok"
    );
}

/// Every value of testdata/e2ee-v3-vectors.json: the desktop's answer to a v3
/// hello, the phone's keys from it, and frames under them.
#[test]
fn every_v3_vector() {
    let v: Value =
        serde_json::from_str(include_str!("../../testdata/e2ee-v3-vectors.json")).unwrap();
    let version = Version::V3;
    assert_eq!(v["version"], version.number());
    assert_eq!(v["labels"]["protocol"], PROTOCOL);
    assert_eq!(v["labels"]["transcriptDomain"], version.transcript_domain());
    assert_eq!(v["labels"]["salt"], version.salt_label());
    assert_eq!(v["labels"]["session"], version.session_label());
    let x = &v["handshake"];
    let client = HostKey::from_secret(arr(x, "clientSecretKeyHex"));
    let desktop = HostKey::from_secret(arr(x, "desktopStaticSecretKeyHex"));
    let ephemeral = HostKey::from_secret(arr(x, "desktopEphemeralSecretKeyHex"));
    assert_eq!(client.public_key(), arr(x, "clientPublicKeyHex"));
    assert_eq!(desktop.public_key(), arr(x, "desktopStaticPublicKeyHex"));
    assert_eq!(
        ephemeral.public_key(),
        arr(x, "desktopEphemeralPublicKeyHex")
    );
    let es = desktop.shared(version, client.public_key()).unwrap();
    let ee = ephemeral.shared(version, client.public_key()).unwrap();
    assert_eq!(es, arr(x, "staticSharedHex"));
    assert_eq!(ee, arr(x, "ephemeralSharedHex"));
    assert_eq!(client.shared(version, desktop.public_key()).unwrap(), es);
    assert_eq!(client.shared(version, ephemeral.public_key()).unwrap(), ee);

    // The desktop's ready, as the phone validates it.
    let ctx = Context::direct();
    let hello = Hello::parse(x["helloJson"].as_str().unwrap(), &ctx).unwrap();
    assert_eq!(hello.version, version);
    let ready = validate_ready(
        x["readyJson"].as_str().unwrap(),
        &hello,
        &desktop.public_key(),
    )
    .unwrap();
    assert_eq!(ready.desktop_ephemeral, Some(ephemeral.public_key()));
    assert_eq!(ready.desktop_nonce, arr(x, "desktopNonceHex"));
    let expected_ready: Value = serde_json::from_str(x["readyJson"].as_str().unwrap()).unwrap();
    assert_eq!(
        hello.ready(
            desktop.public_key(),
            Some(ephemeral.public_key()),
            ready.desktop_nonce
        ),
        expected_ready
    );

    let tr = transcript(
        version,
        &ctx,
        &client.public_key(),
        &arr(x, "clientNonceHex"),
        &desktop.public_key(),
        Some(&ephemeral.public_key()),
        &ready.desktop_nonce,
    );
    assert_eq!(tr, bytes(x, "transcriptHex"));
    assert_eq!(tr.len() as u64, x["transcriptLength"].as_u64().unwrap());
    let k = SessionKeys::derive(
        version,
        &[es, ee].concat(),
        &arr(x, "clientNonceHex"),
        &ready.desktop_nonce,
        &tr,
    );
    assert_eq!(k.transcript_hash, arr(x, "transcriptHashHex"));
    assert_eq!(k.mobile_to_desktop, arr(x, "mobileToDesktopKeyHex"));
    assert_eq!(k.desktop_to_mobile, arr(x, "desktopToMobileKeyHex"));
    assert_eq!(k.session_id, arr(x, "sessionIdHex"));
    // The static key alone does not open the session.
    let static_only = SessionKeys::derive(
        version,
        &es,
        &arr(x, "clientNonceHex"),
        &ready.desktop_nonce,
        &tr,
    );
    for f in x["frames"].as_array().unwrap() {
        let d = f["direction"].as_u64().unwrap() as u8;
        let kind = Kind::try_from(f["kind"].as_u64().unwrap() as u8).unwrap();
        let c = f["counter"].as_u64().unwrap();
        let p = match f["payloadUtf8"].as_str() {
            Some(s) => s.as_bytes().to_vec(),
            None => bytes(f, "payloadHex"),
        };
        let frame = k.seal_at(d, kind, c, &p).unwrap();
        assert_eq!(frame, bytes(f, "frameHex"));
        assert_eq!(k.open_at(d, kind, c, &frame).unwrap(), p);
        assert!(static_only.open_at(d, kind, c, &frame).is_err());
    }
}
