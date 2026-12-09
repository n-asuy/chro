//! Only the runtime that explicitly registered ownership may sweep its orphans.
#![cfg(unix)]
use local_runtime::LocalRuntime;
use runtime::{Runtime, RuntimeOptions};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

const STAND_IN_ENV: &str = "CHRO_SWEEP_IDENTITY_STAND_IN";

/// An opt-in child fixture, preserving its original ignored-by-default status.
#[tokio::test]
#[ignore]
async fn orphaned_session_process_stand_in() {
    if let Ok(address) = std::env::var(STAND_IN_ENV) {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
        let mut ready = tokio::net::TcpStream::connect(address).await.unwrap();
        ready.write_u8(1).await.unwrap();
        terminate.recv().await.unwrap();
        ready.write_u8(2).await.unwrap();
    }
}
struct Orphan(i32);
impl Drop for Orphan {
    fn drop(&mut self) {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(self.0),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
}
fn orphan(runtime_file: &std::path::Path, instance: &str, ready: std::net::SocketAddr) -> Orphan {
    let output = process::std_command("sh")
        .arg("-c")
        .arg("\"$0\" --exact session_sweep_identity::orphaned_session_process_stand_in --ignored >/dev/null 2>&1 & echo $!")
        .arg(std::env::current_exe().unwrap())
        .env(STAND_IN_ENV, ready.to_string())
        .env("CHRO_SESSION", "no-such-session")
        .env("CHRO_RUNTIME_FILE", runtime_file)
        .env("CHRO_SERVER_INSTANCE", instance)
        .stdout(Stdio::piped()).output().unwrap();
    assert!(output.status.success());
    Orphan(
        String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap(),
    )
}
fn alive(pid: i32) -> bool {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}
async fn runtime(temp: &tempfile::TempDir) -> LocalRuntime {
    LocalRuntime::bootstrap(RuntimeOptions {
        user_id: "test-user".into(),
        db_path: Some(temp.path().join(format!("{}.db", Uuid::new_v4()))),
    })
    .await
    .unwrap()
}
#[tokio::test(flavor = "multi_thread")]
async fn only_the_runtime_that_published_the_runtime_file_stops_its_sessions_processes() {
    let _env = super::support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    super::support::configure(&temp);
    let runtime_file = temp.path().join("runtime.json");
    std::env::set_var("CHRO_RUNTIME_FILE", &runtime_file);
    let instance = Uuid::new_v4().to_string();
    let ready = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let orphan = orphan(&runtime_file, &instance, ready.local_addr().unwrap());
    let (mut lifecycle, _) = tokio::time::timeout(Duration::from_secs(10), ready.accept())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lifecycle.read_u8().await.unwrap(), 1);
    assert!(alive(orphan.0), "the stand-in must be running");

    let borrowed = runtime(&temp).await;
    borrowed.session_archived(Uuid::new_v4());
    assert_eq!(
        borrowed.sweep_session_processes().await.unwrap(),
        None,
        "a runtime without explicit ownership cannot sweep"
    );
    assert!(
        alive(orphan.0),
        "a borrowed runtime stopped another server's process"
    );
    assert_eq!(
        lifecycle.try_read(&mut [0]).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );

    let owner = runtime(&temp).await;
    owner.start_session_process_sweeper(&runtime_file, &instance);
    owner.session_archived(Uuid::new_v4());
    assert!(
        tokio::time::timeout(Duration::from_secs(15), owner.sweep_session_processes())
            .await
            .unwrap()
            .unwrap()
            .is_some()
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), lifecycle.read_u8())
            .await
            .expect("the owning runtime must stop its orphan")
            .unwrap(),
        2
    );
}
