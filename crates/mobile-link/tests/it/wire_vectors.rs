//! Every value of testdata/wire-vectors.json, reproduced by `mobile_link::wire`.
use mobile_link::wire::{self, binary, Reply, Request, SubscriptionEvent};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

fn vectors() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/wire-vectors.json");
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

/// `value` read as `T` and written back is `value` again.
fn round_trips<T: DeserializeOwned + Serialize>(value: &Value) -> T {
    let typed: T = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(&serde_json::to_value(&typed).unwrap(), value);
    typed
}

fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|i| (i % 251) as u8).collect()
}

#[test]
fn constants_are_the_protocols() {
    let v = vectors();
    assert_eq!(v["apiGeneration"], wire::API_GENERATION);
    assert_eq!(
        v["hostCapabilities"],
        serde_json::json!(wire::HOST_CAPABILITIES)
    );
    assert_eq!(
        v["clientCapabilities"],
        serde_json::json!(wire::CLIENT_CAPABILITIES)
    );
    assert_eq!(v["binary"]["version"], binary::VERSION);
    assert_eq!(v["binary"]["chunkBytes"], binary::CHUNK_BYTES);
}

#[test]
fn requests_and_their_params() {
    for case in vectors()["requests"].as_array().unwrap() {
        let request: Request = round_trips(&case["request"]);
        let written: Value = serde_json::from_slice(&request.to_json()).unwrap();
        assert_eq!(written, case["request"], "{}", case["name"]);
        let params = &request.params;
        match request.method.as_str() {
            wire::method::CAPABILITIES_UPDATE => {
                round_trips::<wire::CapabilitiesParams>(params);
            }
            wire::method::REQUEST => {
                round_trips::<wire::RequestParams>(params);
            }
            wire::method::SUBSCRIBE => {
                round_trips::<wire::SubscribeParams>(params);
            }
            wire::method::UNSUBSCRIBE => {
                round_trips::<wire::UnsubscribeParams>(params);
            }
            wire::method::EXCHANGE_TICKET => {
                round_trips::<wire::TicketParams>(params);
            }
            wire::method::STATUS => {}
            other => panic!("unknown method {other}"),
        }
    }
}

#[test]
fn replies() {
    for case in vectors()["replies"].as_array().unwrap() {
        let json = serde_json::to_vec(&case["reply"]).unwrap();
        let reply = Reply::parse(&json).unwrap();
        let written: Value = serde_json::from_str(&reply.to_json()).unwrap();
        assert_eq!(written, case["reply"], "{}", case["name"]);
        if reply.streaming {
            SubscriptionEvent::parse(reply.result.clone().unwrap()).unwrap();
        }
    }
}

#[test]
fn subscription_events() {
    for case in vectors()["subscriptionEvents"].as_array().unwrap() {
        let event = SubscriptionEvent::parse(case["event"].clone()).unwrap();
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            case["event"],
            "{}",
            case["name"]
        );
    }
}

#[test]
fn single_binary_frames_byte_for_byte() {
    for case in vectors()["binary"]["frames"].as_array().unwrap() {
        let header: Map<String, Value> = serde_json::from_value(case["header"].clone()).unwrap();
        let chunk = unhex(case["chunkHex"].as_str().unwrap());
        let frame = binary::encode(&header, &chunk);
        assert_eq!(
            hex(&frame),
            case["frameHex"].as_str().unwrap(),
            "{}",
            case["name"]
        );
        let (decoded, body) = binary::decode(&frame).unwrap();
        assert_eq!(decoded, header);
        assert_eq!(body, chunk.as_slice());
    }
}

#[test]
fn chunked_payloads_byte_for_byte() {
    for case in vectors()["binary"]["payloads"].as_array().unwrap() {
        let first: Map<String, Value> = serde_json::from_value(case["first"].clone()).unwrap();
        let body = pattern(case["bodyLength"].as_u64().unwrap() as usize);
        let frames = binary::frames(case["id"].as_str().unwrap(), first, &body);
        let expected = case["frames"].as_array().unwrap();
        assert_eq!(frames.len(), expected.len(), "{}", case["name"]);
        for (frame, want) in frames.iter().zip(expected) {
            let (header, chunk) = binary::decode(frame).unwrap();
            let header_json: Value =
                serde_json::from_str(want["headerJson"].as_str().unwrap()).unwrap();
            assert_eq!(Value::Object(header), header_json);
            assert_eq!(chunk.len() as u64, want["chunkLength"].as_u64().unwrap());
            assert_eq!(
                hex(&Sha256::digest(frame)),
                want["sha256"].as_str().unwrap(),
                "{}",
                case["name"]
            );
        }
    }
}
