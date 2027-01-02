use super::*;
use crate::{session::Recording, Dictation};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn config(url: &str) -> RemoteSttConfig {
    RemoteSttConfig {
        url: url.into(),
        api_key: None,
        model: None,
    }
}

#[test]
fn endpoint_paths_and_language_codes() {
    for (base, root) in [
        (" http://box/ ", ""),
        ("https://box/base/v1/", "/base"),
        ("https://box/base/v1/audio/transcriptions", "/base"),
        ("ssh://user@box:8791/base", "/base"),
        ("ssh://[::1]:80/v1", ""),
    ] {
        let ep = RemoteEndpoint::parse(base).unwrap();
        assert_eq!(ep.health.path(), format!("{root}/health"));
        assert_eq!(
            ep.transcription.path(),
            format!("{root}/v1/audio/transcriptions")
        );
    }
    let ep = RemoteEndpoint::parse("https://box/base/audio/transcriptions").unwrap();
    assert_eq!(
        ep.transcription.as_str(),
        "https://box/base/audio/transcriptions"
    );
    assert_eq!(ep.health.as_str(), "https://box/base/health");
    for language in ["ja", "ja-JP", "Japanese"] {
        assert_eq!(languages::code(language), Some("ja"));
    }
}

#[test]
fn reject_ambiguous_destinations_and_options() {
    for url in [
        "",
        "http://",
        "http:///path",
        "ftp://box",
        "https://user:pass@box",
        "ssh://-oProxyCommand=x:8000",
        "ssh://-a:1",
        "ssh://-a@box:1",
        "ssh://@box:1",
        "ssh://box:0",
        "ssh://box:65536",
        "ssh://box",
        "ssh://:1",
        "ssh://box:1?q",
        "ssh://box:1/#f",
        "ssh://a b:1",
        "ssh://%2da:1",
        "ssh://a@@b:1",
        "ssh://[abc]:1",
    ] {
        assert!(RemoteEndpoint::parse(url).is_err(), "{url}");
    }
}

#[test]
fn wav_is_little_endian_mono_pcm() {
    let wav = encode_wav_16k_mono(&[-2.0, 0.0, 2.0]);
    assert_eq!(&wav[..4], b"RIFF");
    assert_eq!(&wav[4..8], &42u32.to_le_bytes());
    assert_eq!(&wav[8..16], b"WAVEfmt ");
    assert_eq!(&wav[20..24], &[1, 0, 1, 0]);
    assert_eq!(&wav[24..28], &16000u32.to_le_bytes());
    assert_eq!(&wav[32..36], &[2, 0, 16, 0]);
    assert_eq!(&wav[36..40], b"data");
    assert_eq!(&wav[40..], &[6, 0, 0, 0, 0, 128, 0, 0, 255, 127]);
}

async fn server<const N: usize>(
    responses: [(u16, &'static str); N],
) -> (RemoteSttConfig, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let mut requests = vec![];
        for (status, body) in responses {
            let (socket, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(socket);
            let mut request = String::new();
            while !request.ends_with("\r\n\r\n") {
                assert_ne!(reader.read_line(&mut request).await.unwrap(), 0);
            }
            let size = request
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .map_or(0, |(_, v)| v.trim().parse().unwrap());
            let mut data = vec![0; size];
            reader.read_exact(&mut data).await.unwrap();
            request.push_str(&String::from_utf8_lossy(&data));
            requests.push(request);
            let mime = if body.starts_with('{') {
                "application/json"
            } else {
                "text/plain"
            };
            let reply=format!("HTTP/1.1 {status} Mock\r\nContent-Length: {}\r\nContent-Type: {mime}\r\nConnection: close\r\n\r\n{body}",body.len());
            reader.get_mut().write_all(reply.as_bytes()).await.unwrap();
        }
        requests
    });
    (config(&url), task)
}

#[tokio::test]
async fn multipart_recognition_and_server_errors() {
    let (mut cfg, requests) = server([
        (200, r#"{"text":"hello"}"#),
        (200, "plain"),
        (401, r#"{"error":{"message":"denied abc123"}}"#),
        (500, r#"{"error":{"message":"busy"}}"#),
    ])
    .await;
    cfg.model = Some("test-model".into());
    cfg.api_key = Some("abc123".into());
    assert!(!format!("{cfg:?}").contains("abc123"));
    let speech = RemoteSpeech::new(cfg).unwrap();
    assert_eq!(
        speech.transcribe(&[0.1], Some("ja-JP")).await.unwrap(),
        "hello"
    );
    assert_eq!(speech.transcribe(&[], None).await.unwrap(), "plain");
    for reason in ["denied", "busy"] {
        let error = speech.transcribe(&[], None).await.unwrap_err().to_string();
        assert!(error.contains(reason) && !error.contains("abc123"));
    }
    let requests = requests.await.unwrap();
    let request = &requests[0];
    assert!(request.starts_with("POST /v1/audio/transcriptions "));
    assert!(request
        .to_ascii_lowercase()
        .contains("authorization: bearer abc123"));
    for field in [
        "name=\"file\"; filename=\"audio.wav\"",
        "audio/wav",
        "RIFF",
        "name=\"model\"\r\n\r\ntest-model",
        "name=\"language\"\r\n\r\nja",
        "name=\"response_format\"\r\n\r\njson",
    ] {
        assert!(request.contains(field), "{field}");
    }
    assert!(!requests[1].contains("name=\"language\""));
}

#[tokio::test]
async fn health_checks_readiness_and_authentication() {
    let (cfg, requests) = server([
        (200, r#"{"model":"tiny","device":"cpu"}"#),
        (200, r#"{"ok":false}"#),
        (401, r#"{"error":{"message":"denied"}}"#),
    ])
    .await;
    assert_eq!(
        Dictation::probe_remote(&cfg)
            .await
            .unwrap()
            .detail
            .as_deref(),
        Some("tiny / cpu")
    );
    assert!(Dictation::probe_remote(&cfg).await.is_err());
    assert!(Dictation::probe_remote(&cfg)
        .await
        .unwrap_err()
        .to_string()
        .contains("denied"));
    assert!(requests
        .await
        .unwrap()
        .iter()
        .all(|r| r.starts_with("GET /health ")));
}

#[tokio::test]
async fn probe_falls_back_to_a_quarter_second_of_silence() {
    let (cfg, requests) = server([(404, ""), (200, ""), (405, ""), (403, "forbidden")]).await;
    Dictation::probe_remote(&cfg).await.unwrap();
    assert!(Dictation::probe_remote(&cfg)
        .await
        .unwrap_err()
        .to_string()
        .contains("forbidden"));
    let requests = requests.await.unwrap();
    let post = &requests[1];
    assert!(post.starts_with("POST /v1/audio/transcriptions "));
    assert!(post.contains("whisper-1") && post.contains(&"\0".repeat(8000)));
    assert!(!post.contains("name=\"language\""));
}

#[tokio::test]
async fn live_and_final_pieces_use_the_same_remote() {
    let (cfg, requests) = server([(200, "live"), (200, "first"), (200, "second")]).await;
    let speech = Arc::new(RemoteSpeech::new(cfg).unwrap());
    let (send, mut recv) = tokio::sync::mpsc::unbounded_channel();
    let (recording, feed) = Recording::start_remote(
        speech,
        Some("Japanese".into()),
        Some(Box::new(move |words| drop(send.send(words)))),
    );
    let tone: Vec<_> = (0..16000).map(|i| 0.2 * (i as f32 * 0.2).sin()).collect();
    feed.push(&tone, 16000.0);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), recv.recv())
            .await
            .unwrap()
            .unwrap(),
        ["live"]
    );
    for _ in 0..15 {
        for chunk in tone.chunks(1600) {
            feed.push(chunk, 16000.0);
        }
    }
    feed.push(&[0.0; 16000], 16000.0);
    feed.push(&tone, 16000.0);
    assert_eq!(recording.finish().await.pieces, ["first", "second"]);
    assert!(requests
        .await
        .unwrap()
        .iter()
        .all(|r| r.contains("name=\"language\"\r\n\r\nja")));
}

#[cfg(unix)]
#[tokio::test]
async fn ssh_relays_both_requests_and_reports_early_exit() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mock");
    std::fs::write(&path,r#"#!/usr/bin/env python3
import sys, socket, os, select
assert sys.argv[1:9] == ['-T','-o','BatchMode=yes','-o','ClearAllForwardings=yes','-o','ConnectTimeout=10','-W']
assert sys.argv[10:] == ['--','user@box']
host, port = sys.argv[9].split(':')
assert host == '127.0.0.1'
with socket.create_connection((host,int(port))) as s:
    while True:
        for fd in select.select([0,s],[],[])[0]:
            data = os.read(0,65536) if fd == 0 else s.recv(65536)
            if not data: sys.exit(0)
            if fd == 0: s.sendall(data)
            else: sys.stdout.buffer.write(data); sys.stdout.buffer.flush()
"#).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let (cfg, requests) = server([(200, "{}"), (200, "words")]).await;
    let port = Url::parse(&cfg.url).unwrap().port().unwrap();
    let mut speech = RemoteSpeech::new(config(&format!("ssh://user@box:{port}/base"))).unwrap();
    speech.endpoint.ssh.as_mut().unwrap().program = path.clone();
    assert!(speech.tunnel.get().is_none());
    speech.probe().await.unwrap();
    assert_eq!(speech.transcribe(&[0.1], None).await.unwrap(), "words");
    let requests = requests.await.unwrap();
    assert!(requests[0].starts_with("GET /base/health "));
    assert!(requests[1].starts_with("POST /base/v1/audio/transcriptions "));
    std::fs::write(path, "#!/bin/sh\necho unavailable >&2\nexit 1\n").unwrap();
    let err = speech.probe().await.unwrap_err().to_string();
    assert!(err.contains("unavailable"), "{err}");
    let local = speech.tunnel.get().unwrap().port;
    drop(speech);
    tokio::task::yield_now().await;
    assert!(TcpStream::connect(("127.0.0.1", local)).await.is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn relay_forwards_response_after_client_write_eof() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("mock");
    std::fs::write(&program, "#!/bin/sh\ncat >/dev/null\nprintf response\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut target = SshTarget::parse("box:8791").unwrap();
    target.program = program;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut stream, _) = listener.accept().await.unwrap();
    client.write_all(b"request").await.unwrap();
    client.shutdown().await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), relay(&mut stream, target))
        .await
        .unwrap()
        .unwrap();
    drop(stream);
    let mut response = Vec::new();
    client.read_to_end(&mut response).await.unwrap();
    assert_eq!(response, b"response");
}
