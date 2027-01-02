use std::os::unix::fs::{PermissionsExt, symlink};

use tempfile::TempDir;
use tokio::io::AsyncWriteExt;

use super::*;
use crate::env::{ExecutionEnv, RepoContext, SESSION_ENV};

fn policy(session: &str) -> EnvPolicy {
    let mut env = ExecutionEnv::new(RepoContext::default(), false, String::new());
    env.insert(SESSION_ENV, session);
    EnvPolicy::session(&env)
}

fn command(program: &str, args: &[&str]) -> Invocation {
    Invocation {
        program: program.into(),
        args: args.iter().map(|s| s.to_string()).collect(),
    }
}

fn fixture() -> (TempDir, Guest) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let rootfs = root.join("rootfs");
    fs::create_dir(&rootfs).unwrap();
    for id in ["one", "two"] {
        let session = root.join("sessions").join(id);
        for name in ["worktree", "home", "tmp", "browser"] {
            fs::create_dir_all(session.join(name)).unwrap();
        }
        for (cli, home, file) in [
            ("claude", ".claude", ".credentials.json"),
            ("codex", ".codex", "auth.json"),
            ("pi", ".pi/agent", "auth.json"),
        ] {
            fs::create_dir_all(root.join("auth").join(cli)).unwrap();
            let dir = session.join("home").join(home);
            fs::create_dir_all(&dir).unwrap();
            symlink(format!("/run/chro-auth/{cli}/{file}"), dir.join(file)).unwrap();
        }
    }
    let runsc = root.join("runsc");
    (
        tmp,
        Guest {
            root,
            rootfs,
            runsc,
            netns: None,
        },
    )
}

fn stub(guest: &Guest, body: &str) {
    let path = guest.root.join("stub");
    fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    fs::rename(path, &guest.runsc).unwrap();
}

#[test]
fn oci_limits_writable_mounts_and_shares_only_the_selected_auth_parent() {
    let (_tmp, mut guest) = fixture();
    guest.netns = Some("/run/netns/chro-one".into());
    for cli in ["claude", "codex", "pi", "sh"] {
        let cfg = guest
            .config(&command(cli, &["a b"]), None, &policy("one"))
            .unwrap();
        assert_eq!(cfg["root"]["readonly"], true);
        assert_eq!(cfg["root"]["path"], json!(guest.rootfs));
        let process = &cfg["process"];
        assert_eq!(process["user"], json!({"uid":1000,"gid":1000}));
        assert_eq!(process["args"], json!([cli, "a b"]));
        assert_eq!(process["noNewPrivileges"], true);
        assert_eq!(process["capabilities"]["effective"], json!([]));
        assert_eq!(
            cfg["linux"]["namespaces"],
            json!([
                {"type":"pid"},{"type":"mount"},{"type":"ipc"},{"type":"uts"},
                {"type":"network","path":"/run/netns/chro-one"}
            ])
        );
        let session = guest.root.join("sessions/one");
        let mut expected = vec![
            (session.join("worktree"), session.join("worktree")),
            (session.join("home"), "/home/chro".into()),
            (session.join("tmp"), "/tmp".into()),
            (session.join("browser"), "/browser".into()),
        ];
        if cli != "sh" {
            expected.push((
                guest.root.join("auth").join(cli),
                format!("/run/chro-auth/{cli}").into(),
            ));
        }
        let mounts = cfg["mounts"].as_array().unwrap();
        assert_eq!(mounts.len(), expected.len() + 1);
        assert_eq!(mounts[0]["type"], "proc");
        for (mount, (src, dest)) in mounts.iter().skip(1).zip(expected) {
            assert_eq!(mount["type"], "bind");
            assert_eq!(mount["source"], json!(src));
            assert_eq!(mount["destination"], json!(dest));
            assert_eq!(mount["options"], json!(["bind", "rw", "nosuid", "nodev"]));
        }
        for forbidden in [
            "/server",
            "/locks",
            "ops_token",
            "/sessions/two",
            "docker.sock",
            "/dev/kvm",
            "/dev/vhost-vsock",
            "169.254.169.254",
        ] {
            assert!(!cfg.to_string().contains(forbidden));
        }
    }
}

#[test]
fn profile_cannot_change_session_runtime_or_inject_management_variables() {
    let (_tmp, guest) = fixture();
    let mut env = policy("one").set(SESSION_ENV, "two").set("NO_COLOR", "1");
    for key in [
        "CHRO_OPS_TOKEN",
        "INSTANCE_OPS_TOKEN",
        "CHRO_API_TOKEN",
        "CHRO_OWNER_TOKEN",
        "CHRO_RUNTIME_FILE",
        "CHRO_SESSION_TOKEN",
        "CHRO_CLOUD_STATE_ROOT",
        "CHRO_RUNSC",
        "PATH",
        "HOME",
        "LD_PRELOAD",
        "PYTHONPATH",
        "ANTHROPIC_API_KEY",
        "HTTP_PROXY",
        "UNRECOGNIZED",
    ] {
        env = env.set(key, "secret");
    }
    let cfg = guest.config(&command("sh", &[]), None, &env).unwrap();
    assert_eq!(
        cfg["process"]["cwd"],
        json!(guest.root.join("sessions/one/worktree"))
    );
    assert_eq!(
        cfg["process"]["env"],
        json!([
            "PATH=/usr/local/bin:/usr/bin:/bin",
            "HOME=/home/chro",
            "TMPDIR=/tmp",
            "LANG=C.UTF-8",
            "CHROME_USER_DATA_DIR=/browser",
            "NO_COLOR=1"
        ])
    );
    assert_eq!(cfg["linux"]["namespaces"][4], json!({"type":"network"}));
}

#[test]
fn rejects_missing_identity_traversal_and_redirected_mounts() {
    let (_tmp, guest) = fixture();
    let cmd = command("codex", &[]);
    assert!(
        guest
            .config(&cmd, None, &EnvPolicy::helper().set(SESSION_ENV, "one"))
            .is_err()
    );
    for id in ["", ".", "..", "../two", "/tmp", "one/two", "one\0"] {
        assert!(guest.config(&cmd, None, &policy(id)).is_err());
    }
    let other = guest.root.join("sessions/two/worktree");
    let env = policy("one");
    assert!(guest.config(&cmd, Some(&other), &env).is_err());
    let session = guest.root.join("sessions/one");
    let redirected = session.join("worktree/subdir");
    symlink(&other, &redirected).unwrap();
    assert!(guest.config(&cmd, Some(&redirected), &env).is_err());
    fs::remove_dir(session.join("tmp")).unwrap();
    symlink(other, session.join("tmp")).unwrap();
    assert!(guest.config(&cmd, None, &env).is_err());
}

#[tokio::test]
async fn stub_runsc_receives_only_runtime_flags_and_preserves_io_and_exit() {
    let (_tmp, guest) = fixture();
    stub(
        &guest,
        r#"
        test "$1" = --platform=systrap
        test "$2" = --directfs=false
        test "$3" = --network=none
        test "$4" = run
        test "$5" = --bundle
        test "$#" = 7
        test -z "${HOME-}${CHRO_SESSION-}${CHRO_OPS_TOKEN-}"
        test -s "$6/config.json"
        read -r line
        printf 'reply %s' "$line"
        printf 'diagnostic' >&2
        exit 23
    "#,
    );
    let mut child = guest
        .start(
            command("pi", &["--mode", "rpc"]),
            None,
            &policy("one"),
            StdioPlan::piped(),
        )
        .await
        .unwrap();
    let pid = child.id().unwrap();
    child
        .inner()
        .stdin
        .take()
        .unwrap()
        .write_all(b"request\n")
        .await
        .unwrap();
    let output = child.wait_with_output().await.unwrap();
    assert_eq!(output.stdout, b"reply request");
    assert_eq!(output.stderr, b"diagnostic");
    assert_eq!(output.status.code(), Some(23));
    assert_eq!(fs::read_dir(guest.root.join("bundles")).unwrap().count(), 0);
    assert_eq!(
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None),
        Err(nix::errno::Errno::ESRCH)
    );
}

#[tokio::test]
async fn missing_or_failed_runsc_and_unwritable_bundle_never_run_the_payload() {
    let (_tmp, guest) = fixture();
    let marker = guest.root.join("direct");
    let cmd = command("/usr/bin/touch", &[marker.to_str().unwrap()]);
    let env = policy("one");
    assert!(guest.verify().await.is_err());
    assert!(
        guest
            .start(cmd.clone(), None, &env, StdioPlan::output())
            .await
            .is_err()
    );
    stub(&guest, "exit 125");
    assert!(guest.verify().await.is_err());
    let result = guest
        .start(cmd.clone(), None, &env, StdioPlan::output())
        .await
        .unwrap()
        .wait()
        .await
        .unwrap();
    assert_eq!(result.code(), Some(125));
    fs::remove_dir(guest.root.join("bundles")).unwrap();
    fs::write(guest.root.join("bundles"), "not a directory").unwrap();
    assert!(
        guest
            .start(cmd, None, &env, StdioPlan::output())
            .await
            .is_err()
    );
    assert!(!marker.exists());
}

#[tokio::test]
async fn login_excludes_other_sessions_and_preflight_releases_before_turn_exit() {
    let (_tmp, guest) = fixture();
    stub(
        &guest,
        r#"
        if /usr/bin/grep -q '"status"' "$6/config.json"; then
            printf '{"loggedIn":true}'
            exit 0
        fi
        /bin/cat
    "#,
    );
    for (cli, login) in [
        ("codex", vec!["login", "--device-auth"]),
        ("claude", vec!["auth", "login", "--claudeai"]),
    ] {
        let mut first = guest
            .start(
                command(cli, &login),
                None,
                &policy("one"),
                StdioPlan::piped(),
            )
            .await
            .unwrap();
        assert_eq!(
            CliStartLock::at(&guest.root, cli).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        let other = if cli == "codex" { "claude" } else { "codex" };
        assert!(CliStartLock::at(&guest.root, other).is_ok());
        let second = policy("two");
        let turn = guest.start(command(cli, &[]), None, &second, StdioPlan::piped());
        tokio::pin!(turn);
        assert!(
            tokio::time::timeout(Duration::from_millis(80), &mut turn)
                .await
                .is_err()
        );
        assert!(first.wait().await.unwrap().success());
        let mut child = tokio::time::timeout(Duration::from_secs(5), turn)
            .await
            .unwrap()
            .unwrap();
        assert!(child.id().is_some());
        assert!(CliStartLock::at(&guest.root, cli).is_ok());
        assert!(child.wait().await.unwrap().success());
    }
}

#[tokio::test]
async fn failed_preflight_rejects_turn_and_cancelled_login_blocks_reuse() {
    let (_tmp, guest) = fixture();
    stub(&guest, "exit 1");
    assert!(
        guest
            .start(
                command("codex", &["app-server"]),
                None,
                &policy("one"),
                StdioPlan::output()
            )
            .await
            .is_err()
    );
    stub(&guest, "exec /bin/cat");
    let mut child = guest
        .start(
            command("codex", &["login", "--device-auth"]),
            None,
            &policy("one"),
            StdioPlan::piped(),
        )
        .await
        .unwrap();
    // Reap the login before probing the lock. A signal exit must leave the
    // lease quarantined even after the process has released its descriptors.
    child.start_kill().unwrap();
    assert_eq!(
        child.wait().await.unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(
        CliStartLock::at(&guest.root, "codex").unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
}
