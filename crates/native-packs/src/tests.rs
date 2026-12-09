use super::*;
use std::sync::{Arc, Mutex};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

const PAYLOAD: &[u8] = b"native pack transport fixture\n";
const MANIFEST: &[u8] = include_bytes!("../tests/fixtures/manifest.json");
const SIGNATURE: &str = include_str!("../tests/fixtures/manifest.json.minisig");
const PUBLIC_KEY: &str = include_str!("../tests/fixtures/public.pub");

fn config(base: &str, directory: &std::path::Path) -> Config {
    Config::for_test(
        base,
        &directory.join("packs"),
        "0.1.65",
        "aarch64-apple-darwin",
        PUBLIC_KEY,
    )
    .unwrap()
}

async fn server(payload: Vec<u8>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buffer = [0; 4096];
            let n = socket.read(&mut buffer).await.unwrap();
            let request = String::from_utf8_lossy(&buffer[..n]);
            let path = request.split_whitespace().nth(1).unwrap().to_string();
            recorded.lock().unwrap().push(path.clone());
            let body = match path.as_str() {
                "/native-packs-aarch64-apple-darwin.json" => MANIFEST.to_vec(),
                "/native-packs-aarch64-apple-darwin.json.minisig" => SIGNATURE.as_bytes().to_vec(),
                "/syntax-fixture.dylib" => payload.clone(),
                _ => Vec::new(),
            };
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(header.as_bytes()).await;
            let _ = socket.write_all(&body).await;
        }
    });
    (address, requests)
}

#[test]
fn authentication_precedes_manifest_parsing_and_checks_identity() {
    let directory = tempfile::tempdir().unwrap();
    let c = config("http://127.0.0.1:1/", directory.path());
    assert!(c.verify_manifest(MANIFEST, SIGNATURE).is_ok());
    let mut altered = MANIFEST.to_vec();
    altered[0] = b'!';
    assert!(c
        .verify_manifest(&altered, SIGNATURE)
        .unwrap_err()
        .to_string()
        .contains("signature"));
    let mut wrong = c.clone();
    wrong.version = "0.1.66".into();
    assert!(wrong.verify_manifest(MANIFEST, SIGNATURE).is_err());
    wrong = c.clone();
    wrong.target = "x86_64-apple-darwin".into();
    assert!(wrong.verify_manifest(MANIFEST, SIGNATURE).is_err());
}

#[test]
fn production_transport_rejects_credentials_traversal_and_insecure_urls() {
    let dir = tempfile::tempdir().unwrap();
    for base in [
        "http://example.com/",
        "https://user:secret@example.com/",
        "file:///tmp/",
        "https://example.com/#fragment",
        "https://example.com/?token=x",
    ] {
        assert!(
            Config::new(
                base,
                dir.path(),
                "0.1.65",
                "aarch64-apple-darwin",
                PUBLIC_KEY
            )
            .is_err(),
            "{base}"
        );
    }
    for name in [
        "../escape",
        "/absolute",
        "a/b",
        "a\\b",
        ".",
        "..",
        "",
        "name%2fdylib",
        "x:stream",
        "a\0b",
    ] {
        assert!(!safe_component(name), "{name:?}");
    }
}

#[tokio::test]
async fn construction_does_no_io_and_verified_cache_works_offline() {
    let directory = tempfile::tempdir().unwrap();
    let cache = directory.path().join("not-created");
    let (base, seen) = server(PAYLOAD.to_vec()).await;
    let manager = Manager::new(config(&base, &cache));
    assert!(!cache.exists());
    assert!(seen.lock().unwrap().is_empty());
    let artifact = manager.acquire("fixture", Kind::Syntax).await.unwrap();
    assert_eq!(artifact.read_bytes().unwrap(), PAYLOAD);
    assert_eq!(seen.lock().unwrap().len(), 3);
    let offline = Manager::new(config("http://127.0.0.1:1/", &cache));
    let artifact = offline.acquire("fixture", Kind::Syntax).await.unwrap();
    assert_eq!(artifact.read_bytes().unwrap(), PAYLOAD);
}

#[tokio::test]
async fn altered_download_never_becomes_a_verified_artifact() {
    for body in [
        b"wrong digest, same length!!!!!".to_vec(),
        vec![b'x'; 2],
        vec![b'x'; 1024],
    ] {
        let directory = tempfile::tempdir().unwrap();
        let (base, _) = server(body).await;
        let manager = Manager::new(config(&base, directory.path()));
        assert!(manager.acquire("fixture", Kind::Syntax).await.is_err());
        assert!(manager.cached("fixture", Kind::Syntax).is_err());
    }
}

#[tokio::test]
async fn cache_tampering_and_kind_confusion_are_rejected_before_loading() {
    let directory = tempfile::tempdir().unwrap();
    let (base, _) = server(PAYLOAD.to_vec()).await;
    let manager = Manager::new(config(&base, directory.path()));
    let artifact = manager.acquire("fixture", Kind::Syntax).await.unwrap();
    assert!(manager.cached("fixture", Kind::SpeechEngine).is_err());
    std::fs::write(artifact.path(), b"tampered").unwrap();
    assert!(manager.cached("fixture", Kind::Syntax).is_err());
}

#[tokio::test]
async fn offline_missing_pack_is_a_recoverable_miss_and_never_loads_code() {
    let directory = tempfile::tempdir().unwrap();
    let manager = Manager::new(config("http://127.0.0.1:1/", directory.path()));
    assert!(manager.acquire("fixture", Kind::Syntax).await.is_err());
    assert!(manager.cached("fixture", Kind::Syntax).is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_cache_entries_cannot_redirect_verified_reads() {
    let directory = tempfile::tempdir().unwrap();
    let (base, _) = server(PAYLOAD.to_vec()).await;
    let manager = Manager::new(config(&base, directory.path()));
    let artifact = manager.acquire("fixture", Kind::Syntax).await.unwrap();
    let target = directory.path().join("outside");
    std::fs::write(&target, PAYLOAD).unwrap();
    std::fs::remove_file(artifact.path()).unwrap();
    std::os::unix::fs::symlink(&target, artifact.path()).unwrap();
    assert!(manager.cached("fixture", Kind::Syntax).is_err());
}

#[tokio::test]
async fn concurrent_requests_share_one_authenticated_download() {
    let directory = tempfile::tempdir().unwrap();
    let (base, seen) = server(PAYLOAD.to_vec()).await;
    let manager = Arc::new(Manager::new(config(&base, directory.path())));
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let manager = manager.clone();
        tasks.push(tokio::spawn(async move {
            manager
                .acquire("fixture", Kind::Syntax)
                .await
                .unwrap()
                .read_bytes()
                .unwrap()
        }));
    }
    for task in tasks {
        assert_eq!(task.await.unwrap(), PAYLOAD);
    }
    assert_eq!(seen.lock().unwrap().len(), 3);
}

#[cfg(unix)]
#[tokio::test]
async fn hardlinked_cache_entries_are_not_admitted() {
    let directory = tempfile::tempdir().unwrap();
    let (base, _) = server(PAYLOAD.to_vec()).await;
    let manager = Manager::new(config(&base, directory.path()));
    let artifact = manager.acquire("fixture", Kind::Syntax).await.unwrap();
    std::fs::hard_link(artifact.path(), directory.path().join("alias")).unwrap();
    assert!(manager.cached("fixture", Kind::Syntax).is_err());
}

#[tokio::test]
async fn transport_verification_does_not_admit_unsigned_native_code() {
    let directory = tempfile::tempdir().unwrap();
    let (base, _) = server(PAYLOAD.to_vec()).await;
    let manager = Manager::new(config(&base, directory.path()));
    let artifact = manager.acquire("fixture", Kind::Syntax).await.unwrap();
    assert!(native::Library::open(artifact).is_err());
}

#[test]
fn authentic_metadata_must_also_satisfy_the_pack_contract() {
    macro_rules! rejected {
        ($($case:literal),+ $(,)?) => {[$((include_bytes!(concat!("../tests/fixtures/rejected-",$case,".json")).as_slice(), include_str!(concat!("../tests/fixtures/rejected-",$case,".json.minisig")))),+]};
    }
    let directory = tempfile::tempdir().unwrap();
    let config = config("http://127.0.0.1:1/", directory.path());
    for (bytes, signature) in rejected!(
        "schema",
        "abi",
        "version",
        "target",
        "traversal",
        "zero-size",
        "huge-code",
        "digest",
        "duplicate",
        "unknown-field"
    ) {
        config
            .key
            .verify(bytes, &Signature::decode(signature).unwrap(), false)
            .unwrap();
        assert!(config.verify_manifest(bytes, signature).is_err());
    }
}

#[tokio::test]
async fn cached_metadata_is_authenticated_again_before_each_admission() {
    let directory = tempfile::tempdir().unwrap();
    let (base, _) = server(PAYLOAD.to_vec()).await;
    let manager = Manager::new(config(&base, directory.path()));
    manager.acquire("fixture", Kind::Syntax).await.unwrap();
    let manifest = manager.config.root().join("manifest.json");
    let mut bytes = std::fs::read(&manifest).unwrap();
    bytes[0] = b'!';
    std::fs::write(&manifest, &bytes).unwrap();
    assert!(manager.cached("fixture", Kind::Syntax).is_err());
    std::fs::write(&manifest, MANIFEST).unwrap();
    std::fs::write(
        manager.config.root().join("manifest.minisig"),
        "invalid signature",
    )
    .unwrap();
    assert!(manager.cached("fixture", Kind::Syntax).is_err());
}

#[cfg(unix)]
#[test]
fn non_regular_cache_entries_are_rejected_without_waiting_for_a_writer() {
    use std::os::unix::ffi::OsStrExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("fifo");
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    assert!(open_regular(&path).is_err());
}

#[tokio::test]
async fn a_held_artifact_can_be_read_and_verified_concurrently() {
    let directory = tempfile::tempdir().unwrap();
    let (base, _) = server(PAYLOAD.to_vec()).await;
    let manager = Manager::new(config(&base, directory.path()));
    let artifact = Arc::new(manager.acquire("fixture", Kind::Syntax).await.unwrap());
    let mut readers = Vec::new();
    for _ in 0..8 {
        let artifact = artifact.clone();
        readers.push(std::thread::spawn(move || {
            for _ in 0..32 {
                artifact.verify_again().unwrap();
                assert_eq!(artifact.read_bytes().unwrap(), PAYLOAD);
            }
        }));
    }
    for reader in readers {
        reader.join().unwrap();
    }
}

#[tokio::test]
async fn acquisition_reports_received_bytes_and_presence_follows_the_signed_inventory() {
    let directory = tempfile::tempdir().unwrap();
    let cache = directory.path().join("packs");
    let (base, _) = server(PAYLOAD.to_vec()).await;
    let manager = Manager::new(config(&base, &cache));
    assert!(!manager.present("fixture", Kind::Syntax));
    assert_eq!(manager.cached_bytes("fixture", Kind::Syntax), None);
    let mut progress = Vec::new();
    manager
        .acquire_with_progress("fixture", Kind::Syntax, |bytes| progress.push(bytes))
        .await
        .unwrap();
    assert_eq!(progress.last(), Some(&(PAYLOAD.len() as u64)));
    assert!(progress.windows(2).all(|pair| pair[0] <= pair[1]));
    assert!(manager.present("fixture", Kind::Syntax));
    assert!(!manager.present("fixture", Kind::SpeechEngine));
    assert_eq!(
        manager.cached_bytes("fixture", Kind::Syntax),
        Some(PAYLOAD.len() as u64)
    );

    // A cache hit reports the whole artifact at once.
    let mut again = Vec::new();
    manager
        .acquire_with_progress("fixture", Kind::Syntax, |bytes| again.push(bytes))
        .await
        .unwrap();
    assert_eq!(again, [PAYLOAD.len() as u64]);

    // Presence is a size check against the signed inventory, like a model file.
    let file = manager
        .cached("fixture", Kind::Syntax)
        .unwrap()
        .path()
        .to_path_buf();
    let root = file.parent().unwrap().parent().unwrap().to_path_buf();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap()
        .write_all(b"!")
        .unwrap();
    assert!(!manager.present("fixture", Kind::Syntax));
    std::fs::write(root.join("manifest.minisig"), "untrusted").unwrap();
    assert_eq!(manager.cached_bytes("fixture", Kind::Syntax), None);
}

#[cfg(unix)]
#[tokio::test]
async fn other_versions_are_pruned_and_the_current_one_is_kept() {
    let directory = tempfile::tempdir().unwrap();
    let (base, _) = server(PAYLOAD.to_vec()).await;
    let manager = Manager::new(config(&base, directory.path()));
    manager.acquire("fixture", Kind::Syntax).await.unwrap();
    let packs = directory.path().join("packs");
    std::fs::create_dir_all(packs.join("0.1.64/aarch64-apple-darwin")).unwrap();
    std::fs::write(
        packs.join("0.1.64/aarch64-apple-darwin/manifest.json"),
        "{}",
    )
    .unwrap();
    let outside = directory.path().join("keep");
    std::fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, packs.join("0.1.63")).unwrap();
    manager.prune_other_versions().unwrap();
    assert!(!packs.join("0.1.64").exists());
    assert!(std::fs::symlink_metadata(packs.join("0.1.63")).is_err());
    assert!(outside.exists(), "a link is removed, never followed");
    assert!(manager.present("fixture", Kind::Syntax));
}
