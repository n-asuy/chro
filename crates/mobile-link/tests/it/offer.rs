use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use mobile_link::*;
use serde_json::{json, Map, Value};

fn public_key() -> [u8; 32] {
    std::array::from_fn(|i| i as u8)
}

fn token() -> String {
    "ab".repeat(24)
}

fn valid() -> Map<String, Value> {
    json!({"v":2,"endpoint":"ws://192.168.1.23:6768","deviceToken":token(),"publicKeyB64":STANDARD.encode(public_key()),"pairedDeviceId":"0b7e7f0e-2b9d-4c1e-9a7a-6f1d2a3b4c5d","scope":"mobile"})
        .as_object()
        .unwrap()
        .clone()
}

fn code(fields: &Map<String, Value>) -> String {
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(fields).unwrap())
}

fn rejected(text: &str) -> bool {
    Offer::decode(text, CodeSource::Paste).is_err()
}

#[test]
fn decodes_the_desktops_url() {
    let offer = Offer::decode(
        &format!("chro://pair?code={}", code(&valid())),
        CodeSource::Camera,
    )
    .unwrap();
    assert_eq!(offer.endpoint.to_string(), "ws://192.168.1.23:6768");
    assert_eq!(offer.device_token, token());
    assert_eq!(offer.public_key, public_key());
    assert_eq!(offer.public_key_b64(), STANDARD.encode(public_key()));
    assert_eq!(
        offer.paired_device_id.as_deref(),
        Some("0b7e7f0e-2b9d-4c1e-9a7a-6f1d2a3b4c5d")
    );
    assert_eq!(offer.scope, Some(OfferScope::Mobile));
}

#[test]
fn decodes_what_the_desktop_issues() {
    let path = std::env::temp_dir().join(format!("chro-offer-{}", rand::random::<u64>()));
    let mut registry = Registry::open(&path).unwrap();
    let host = HostKey::generate();
    let issued = Offers::default()
        .issue(
            &mut registry,
            &host,
            "ws://10.0.0.2:7000",
            "Phone",
            &Scope::ALL,
            1,
            false,
        )
        .unwrap();
    let offer = Offer::decode(&issued.pairing_url, CodeSource::Camera).unwrap();
    assert_eq!(offer.endpoint.to_string(), "ws://10.0.0.2:7000");
    assert_eq!(offer.device_token, issued.offer.device_token);
    assert_eq!(offer.public_key, host.public_key());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn accepts_standard_base64_with_padding() {
    let mut fields = valid();
    fields.insert("pairedDeviceId".into(), json!("??>>??"));
    let standard = STANDARD.encode(serde_json::to_vec(&fields).unwrap());
    assert!(standard.ends_with('=') || standard.contains('+') || standard.contains('/'));
    let escaped: String = standard
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let offer = Offer::decode(&format!("chro://pair?code={escaped}"), CodeSource::Camera).unwrap();
    assert_eq!(offer.device_token, token());
    assert_eq!(Offer::decode(&standard, CodeSource::Paste).unwrap(), offer);
}

#[test]
fn bare_code_only_from_paste() {
    assert_eq!(
        Offer::decode(&code(&valid()), CodeSource::Camera).unwrap_err(),
        NotAPairingCode(CodeSource::Camera)
    );
    assert_eq!(
        Offer::decode(&code(&valid()), CodeSource::Paste)
            .unwrap()
            .device_token,
        token()
    );
}

#[test]
fn scheme_and_host_are_case_insensitive_and_whitespace_is_trimmed() {
    let text = format!("  \nCHRO://Pair/?code={}\t ", code(&valid()));
    assert_eq!(
        Offer::decode(&text, CodeSource::Camera)
            .unwrap()
            .device_token,
        token()
    );
}

#[test]
fn fragment_is_used_when_there_is_no_code_query() {
    let text = format!("chro://pair#{}", code(&valid()));
    assert_eq!(
        Offer::decode(&text, CodeSource::Camera)
            .unwrap()
            .device_token,
        token()
    );
}

#[test]
fn other_hosts_paths_and_schemes_are_rejected() {
    let c = code(&valid());
    for text in [
        format!("chro://pairing?code={c}"),
        format!("chro://pair/extra?code={c}"),
        format!("other://pair?code={c}"),
        format!("https://example.com/pair?code={c}"),
        "chro://pair".to_owned(),
        "chro://pair?code=".to_owned(),
    ] {
        assert!(rejected(&text), "{text}");
    }
}

#[test]
fn code_syntax_is_checked() {
    let c = code(&valid());
    for text in [
        format!("{c}==="),
        format!("{c}!"),
        "a".to_owned(),
        "A".repeat(MAX_OFFER_CODE_LENGTH + 1),
        "AAAAA".to_owned(),
    ] {
        assert!(rejected(&text), "{}", &text[..text.len().min(20)]);
    }
}

#[test]
fn offer_fields_are_validated() {
    let mut cases = Vec::new();
    let mut with = |key: &str, value: Option<Value>| {
        let mut fields = valid();
        match value {
            Some(v) => fields.insert(key.into(), v),
            None => fields.remove(key),
        };
        cases.push(fields);
    };
    with("v", Some(json!(1)));
    with("v", Some(json!("2")));
    with("v", Some(json!(true)));
    with("endpoint", None);
    with("endpoint", Some(json!("")));
    with("endpoint", Some(json!("http://192.168.1.23:6768")));
    with("endpoint", Some(json!("ws://")));
    with("endpoint", Some(json!("ws://user@host:6768")));
    with("endpoint", Some(json!("ws://host:6768/path")));
    with("endpoint", Some(json!("ws://host:0")));
    with("deviceToken", Some(json!("")));
    with("deviceToken", None);
    with("publicKeyB64", Some(json!(STANDARD.encode([0u8; 31]))));
    with(
        "publicKeyB64",
        Some(json!(STANDARD.encode(public_key()).trim_end_matches('='))),
    );
    with("scope", Some(json!("admin")));
    with("pairedDeviceId", Some(json!("")));
    let mut runtime_with_relay = valid();
    runtime_with_relay.insert("scope".into(), json!("runtime"));
    runtime_with_relay.insert("relay".into(), json!({"v": 1}));
    cases.push(runtime_with_relay);
    for fields in cases {
        assert!(rejected(&code(&fields)), "{fields:?}");
    }
}

#[test]
fn not_json_is_rejected() {
    assert!(rejected(&URL_SAFE_NO_PAD.encode("not json")));
    assert!(rejected(&URL_SAFE_NO_PAD.encode("[1]")));
}

#[test]
fn unknown_fields_and_optional_ones_are_ignored() {
    let mut fields = valid();
    fields.insert("hostDescriptor".into(), json!({"junk": true}));
    fields.insert("future".into(), json!(42));
    fields.remove("pairedDeviceId");
    fields.remove("scope");
    let offer = Offer::decode(&code(&fields), CodeSource::Paste).unwrap();
    assert_eq!(offer.device_token, token());
    assert_eq!(offer.paired_device_id, None);
    assert_eq!(offer.scope, None);
}

#[test]
fn endpoint_gets_the_default_port() {
    for (given, normalized) in [
        ("ws://192.168.1.23", "ws://192.168.1.23:6768"),
        ("wss://desk.example.ts.net", "wss://desk.example.ts.net:443"),
        (
            "WS://Mac.Tail1234.ts.net:7443/",
            "ws://mac.tail1234.ts.net:7443",
        ),
        (
            "ws://[fd7a:115c:a1e0::1]:7000",
            "ws://[fd7a:115c:a1e0::1]:7000",
        ),
    ] {
        let mut fields = valid();
        fields.insert("endpoint".into(), json!(given));
        let offer = Offer::decode(&code(&fields), CodeSource::Paste).unwrap();
        assert_eq!(offer.endpoint.to_string(), normalized, "{given}");
    }
}

#[test]
fn a_magic_dns_endpoint_keeps_its_hostname_and_custom_port() {
    let mut fields = valid();
    fields.insert("endpoint".into(), json!("ws://mac.tail1234.ts.net:7443"));
    let offer = Offer::decode(
        &format!("chro://pair?code={}", code(&fields)),
        CodeSource::Camera,
    )
    .unwrap();
    assert_eq!(offer.endpoint.host, "mac.tail1234.ts.net");
    assert_eq!(offer.endpoint.port, 7443);
    assert!(!offer.endpoint.secure);
    assert_eq!(
        Offer::decode(&offer.pairing_url(), CodeSource::Camera).unwrap(),
        offer
    );
}

#[test]
fn encode_is_the_inverse_of_decode() {
    let offer = Offer::decode(
        &format!("chro://pair?code={}", code(&valid())),
        CodeSource::Camera,
    )
    .unwrap();
    assert_eq!(
        Offer::decode(&offer.pairing_url(), CodeSource::Camera).unwrap(),
        offer
    );
}
