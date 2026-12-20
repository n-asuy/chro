use chacha20poly1305::{
    aead::{Aead, Payload},
    ChaCha20Poly1305, KeyInit,
};
use mobile_link::{Framer, Kind, SessionKeys, Version};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn rfc8439_section_2_8_2() {
    let key: [u8; 32] = std::array::from_fn(|i| 0x80 + i as u8);
    let cipher = ChaCha20Poly1305::new((&key).into());
    let nonce = hex("070000004041424344454647");
    let aad = hex("50515253c0c1c2c3c4c5c6c7");
    let msg = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
    let expected = hex(concat!(
        "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6",
        "3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36",
        "92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc",
        "3ff4def08e4b7a9de576d26586cec64b6116",
        "1ae10b594f09e26a7e902ecbd0600691"
    ));
    assert_eq!(
        cipher
            .encrypt(nonce.as_slice().into(), Payload { msg, aad: &aad })
            .unwrap(),
        expected
    );
}

#[test]
fn frame_vector_binds_session_direction_kind_and_big_endian_counter() {
    let mut keys = SessionKeys {
        version: Version::V4,
        mobile_to_desktop: std::array::from_fn(|i| i as u8),
        desktop_to_mobile: [1; 32],
        session_id: [7; 32],
        transcript_hash: [0; 32],
    };
    let c = 0x0102030405060708;
    let frame = keys.seal_at(0, Kind::Binary, c, b"frame").unwrap();
    assert_eq!(frame, hex("d2d2bdd0a1b204ecd7d64b9d88a1fba4219836b99f"));
    keys.session_id[31] ^= 1;
    assert!(keys.open_at(0, Kind::Binary, c, &frame).is_err());
}

#[test]
fn v4_rejects_tampering_replay_gaps_reflection_and_kind_confusion() {
    let keys = SessionKeys::derive(Version::V4, &[8; 64], &[1; 32], &[2; 32], b"session");
    assert_ne!(keys.mobile_to_desktop, keys.desktop_to_mobile);
    let mut phone = Framer::initiator(keys.clone());
    let mut host = Framer::responder(keys);
    let first = phone.seal(Kind::Text, b"first").unwrap();
    let second = phone.seal(Kind::Binary, b"").unwrap();
    assert!(phone.open(Kind::Text, &first).is_err());
    assert!(host.open(Kind::Binary, &second).is_err());
    assert!(host.open(Kind::Binary, &first).is_err());
    assert!(host.open(Kind::Text, &first[..15]).is_err());
    for i in 0..first.len() {
        let mut bad = first.clone();
        bad[i] ^= 1;
        assert!(host.open(Kind::Text, &bad).is_err());
    }
    assert_eq!(host.open(Kind::Text, &first).unwrap(), b"first");
    assert!(host.open(Kind::Text, &first).is_err());
    assert!(host.open(Kind::Binary, &second).unwrap().is_empty());
    let reply = host.seal(Kind::Text, b"reply").unwrap();
    assert_eq!(phone.open(Kind::Text, &reply).unwrap(), b"reply");
}

#[cfg(not(feature = "legacy"))]
#[test]
fn phone_build_only_recognizes_v4() {
    for version in 0..4 {
        assert_eq!(Version::parse(version), None);
    }
    assert_eq!(Version::parse(4), Some(Version::V4));
}
