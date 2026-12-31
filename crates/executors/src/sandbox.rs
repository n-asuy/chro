//! Guest-only executor boundary. The VM image provides a private, read-only
//! /opt/chro/session-rootfs, /usr/local/bin/runsc and its release pins in
//! CHRO_CLOUD_RUNSC_SHA256 and CHRO_CLOUD_RUNSC_VERSION (first version line).
//! Admission provisions sessions/<id>/{worktree,home,tmp,browser} and auth/<cli>
//! for uid/gid 1000. Their parents, locks and bundles stay supervisor-owned.
//! Only the CLI's credential file in its private home points at /run/chro-auth.
//! No guest path or runtime option is taken from a command profile.

use std::{
    env, fs,
    fs::{File, OpenOptions, TryLockError},
    io::{self, Error, ErrorKind},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::ExitStatus,
    time::Duration,
};

use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    ExecutorError,
    env::EnvPolicy,
    spawn::{AgentChild, Invocation, StdioPlan},
};

const RUNSC: &str = "/usr/local/bin/runsc";
const ROOTFS: &str = "/opt/chro/session-rootfs";
const FLAGS: [&str; 2] = ["--platform=systrap", "--directfs=false"];

fn invalid(reason: &str) -> Error {
    Error::new(ErrorKind::InvalidInput, format!("cloud sandbox: {reason}"))
}

fn state_root() -> PathBuf {
    env::var_os("CHRO_CLOUD_STATE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/var/lib/chro".into())
}

fn directory(path: &Path) -> io::Result<()> {
    if path.to_str().is_none()
        || !path.is_absolute()
        || path == Path::new("/")
        || path.canonicalize()? != path
        || !path.is_dir()
    {
        return Err(invalid("expected a dedicated directory without symlinks"));
    }
    Ok(())
}

fn private_dir(path: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => directory(path),
        Err(e) => Err(e),
    }
}

/// A VM-wide advisory lock. Status probes can skip a busy CLI. Turn startup
/// waits asynchronously, and login retains ownership until runsc is reaped.
#[derive(Debug)]
pub struct CliStartLock(File);

impl CliStartLock {
    pub fn try_acquire(cli: &str) -> io::Result<Self> {
        if !crate::spawn::cloud_guest() {
            return Err(invalid("CLI locks are guest-only"));
        }
        Self::at(&state_root(), cli)
    }

    fn at(root: &Path, cli: &str) -> io::Result<Self> {
        if !matches!(cli, "claude" | "codex") {
            return Err(invalid("unsupported CLI lock"));
        }
        directory(root)?;
        let locks = root.join("locks");
        private_dir(&locks)?;
        let dir = locks.join(cli);
        private_dir(&dir)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(dir.join(".chro-start.lock"))?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(invalid("invalid CLI lock file"));
        }
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(Error::new(
                    ErrorKind::WouldBlock,
                    "cloud CLI startup is busy",
                ));
            }
            Err(TryLockError::Error(e)) => return Err(e),
        }
        if file.metadata()?.len() != 0 {
            return Err(invalid("previous CLI exit unconfirmed, recovery required"));
        }
        Ok(Self(file))
    }

    async fn acquire(root: &Path, cli: &str, wait: bool) -> io::Result<Self> {
        loop {
            match Self::at(root, cli) {
                Err(e) if wait && e.kind() == ErrorKind::WouldBlock => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                result => return result,
            }
        }
    }
}

struct Guest {
    root: PathBuf,
    rootfs: PathBuf,
    runsc: PathBuf,
    netns: Option<PathBuf>,
}

fn session_id(policy: &EnvPolicy) -> io::Result<&str> {
    policy
        .guest_session()
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 128
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
        .ok_or_else(|| invalid("missing or invalid session identifier"))
}

impl Guest {
    fn from_host(id: &str) -> io::Result<Self> {
        let netns = match env::var_os("CHRO_CLOUD_NETNS_DIR") {
            None => None,
            // Only the network supervisor publishes these handles, after
            // enforcing the guest, management and link-local egress blocks.
            Some(dir) if dir == "/run/netns" => {
                let path = Path::new(&dir).join(format!("chro-{id}"));
                if path.canonicalize()? != path || !path.is_file() || path.metadata()?.uid() != 0 {
                    return Err(invalid("unregistered network namespace"));
                }
                Some(path)
            }
            Some(_) => return Err(invalid("invalid network namespace directory")),
        };
        Ok(Self {
            root: state_root(),
            rootfs: ROOTFS.into(),
            runsc: RUNSC.into(),
            netns,
        })
    }

    async fn verify(&self) -> io::Result<()> {
        let meta = self.runsc.symlink_metadata()?;
        if !meta.is_file()
            || meta.uid() != 0
            || meta.mode() & 0o022 != 0
            || meta.mode() & 0o111 == 0
            || self.runsc.canonicalize()? != self.runsc
        {
            return Err(invalid("untrusted runsc binary"));
        }
        let pin =
            env::var("CHRO_CLOUD_RUNSC_SHA256").map_err(|_| invalid("missing runsc digest"))?;
        let version =
            env::var("CHRO_CLOUD_RUNSC_VERSION").map_err(|_| invalid("missing runsc version"))?;
        if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) || version.is_empty() {
            return Err(invalid("invalid runsc release pins"));
        }
        // Verify the image binary before executing even its version command.
        let digest = process::tokio_command("/usr/bin/sha256sum")
            .env_clear()
            .arg(&self.runsc)
            .kill_on_drop(true)
            .output()
            .await?;
        if !digest.status.success() || !digest.stdout.starts_with(pin.as_bytes()) {
            return Err(invalid("runsc digest mismatch"));
        }
        let output = self.runtime().arg("--version").output().await?;
        if !output.status.success()
            || output.stdout.split(|&c| c == b'\n').next() != Some(version.as_bytes())
        {
            return Err(invalid("runsc version mismatch"));
        }
        Ok(())
    }

    fn runtime(&self) -> tokio::process::Command {
        let mut cmd = process::tokio_command(&self.runsc);
        cmd.env_clear()
            .current_dir("/")
            .args(FLAGS)
            .kill_on_drop(true);
        cmd
    }

    fn config(
        &self,
        invocation: &Invocation,
        cwd: Option<&Path>,
        policy: &EnvPolicy,
    ) -> io::Result<Value> {
        let id = session_id(policy)?;
        directory(&self.root)?;
        directory(&self.rootfs)?;
        let session = self.root.join("sessions").join(id);
        let worktree = session.join("worktree");
        let cwd = match cwd {
            Some(path) if path == env::temp_dir() => Path::new("/tmp"),
            Some(path)
                if path.to_str().is_some()
                    && path.starts_with(&worktree)
                    && path.canonicalize()? == path =>
            {
                path
            }
            Some(_) => return Err(invalid("working directory outside session worktree")),
            None => &worktree,
        };
        let mut mounts = vec![json!({"destination":"/proc","type":"proc","source":"proc",
            "options":["nosuid","noexec","nodev"]})];
        let mut bind = |source: PathBuf, destination: &Path| -> io::Result<()> {
            directory(&source)?;
            mounts.push(
                json!({"type":"bind", "source":source, "destination":destination,
                "options":["bind","rw","nosuid","nodev"]}),
            );
            Ok(())
        };
        // Keep worktree paths stable for CLI protocols that also send cwd over stdin.
        bind(worktree.clone(), &worktree)?;
        bind(session.join("home"), Path::new("/home/chro"))?;
        bind(session.join("tmp"), Path::new("/tmp"))?;
        bind(session.join("browser"), Path::new("/browser"))?;
        if let Some(cli) = cli_name(invocation) {
            // The private CLI directory holds transcripts, settings and SQLite.
            // Admission installs just one link to the shared credential parent.
            // Refuse a stale private credential instead of silently using it.
            let (home, credential) = match cli {
                "claude" => (".claude", ".credentials.json"),
                "codex" => (".codex", "auth.json"),
                _ => (".pi/agent", "auth.json"),
            };
            let home = session.join("home").join(home);
            directory(&home)?;
            let target = Path::new("/run/chro-auth").join(cli);
            if fs::read_link(home.join(credential))? != target.join(credential) {
                return Err(invalid("invalid CLI credential link"));
            }
            bind(self.root.join("auth").join(cli), &target)?;
        }
        let mut network = json!({"type":"network"});
        if let Some(path) = &self.netns {
            network["path"] = json!(path);
        }
        let mut args = vec![
            invocation
                .program
                .to_str()
                .ok_or_else(|| invalid("invalid executable"))?,
        ];
        args.extend(invocation.args.iter().map(String::as_str));
        if args[0].is_empty() || args.iter().any(|s| s.contains('\0')) {
            return Err(invalid("invalid process arguments"));
        }
        Ok(json!({
            "ociVersion":"1.0.2", "root":{"path":self.rootfs,"readonly":true},
            "hostname":"chro",
            "process":{
                "terminal":false, "user":{"uid":1000,"gid":1000},
                "noNewPrivileges":true, "capabilities":{
                    "bounding":[], "effective":[], "inheritable":[], "permitted":[], "ambient":[]
                },
                "cwd":cwd, "args":args, "env":policy.guest_env()
            },
            "mounts":mounts,
            "linux":{"namespaces":[{"type":"pid"},{"type":"mount"},{"type":"ipc"},{"type":"uts"},network]}
        }))
    }

    fn launch(
        &self,
        config: Value,
        stdio: StdioPlan,
        lock: Option<CliStartLock>,
    ) -> io::Result<AgentChild> {
        let bundles = self.root.join("bundles");
        private_dir(&bundles)?;
        let name = format!("chro-{}", Uuid::new_v4());
        let path = bundles.join(&name);
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        let lease = Lease { path, lock };
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(lease.path.join("config.json"))?;
        serde_json::to_writer(&file, &config)?;
        file.sync_all()?;
        let mut cmd = self.runtime();
        cmd.arg(if self.netns.is_some() {
            "--network=sandbox"
        } else {
            "--network=none"
        })
        .args(["run", "--bundle"])
        .arg(&lease.path)
        .arg(name)
        .stdin(stdio.stdin)
        .stdout(stdio.stdout)
        .stderr(stdio.stderr);
        if let Some(lock) = &lease.lock {
            lock.0.set_len(1)?;
        }
        let group = match process::group(&mut cmd).kill_on_drop(true).spawn() {
            Ok(child) => child,
            Err(e) => {
                if let Some(lock) = &lease.lock {
                    lock.0.set_len(0)?;
                }
                return Err(e);
            }
        };
        let mut child = AgentChild::from(group);
        child.sandbox = Some(lease);
        Ok(child)
    }
}

fn cli_name(invocation: &Invocation) -> Option<&str> {
    invocation
        .program
        .file_name()?
        .to_str()
        .filter(|name| matches!(*name, "claude" | "codex" | "pi"))
}

/// A nonempty lock file also blocks reuse if the supervisor dies or the wait
/// is cancelled. Only a confirmed exit clears it.
pub(crate) struct Lease {
    path: PathBuf,
    lock: Option<CliStartLock>,
}

impl Lease {
    pub(crate) fn finish(self, status: ExitStatus) -> io::Result<()> {
        if let Some(lock) = &self.lock {
            if status.code().is_none() {
                return Err(invalid("runsc exit unconfirmed, CLI lock quarantined"));
            }
            lock.0.set_len(0)?;
        }
        Ok(())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.path.join("config.json"));
        let _ = fs::remove_dir(&self.path);
    }
}

pub(crate) async fn spawn(
    invocation: Invocation,
    cwd: Option<&Path>,
    policy: EnvPolicy,
    stdio: StdioPlan,
) -> Result<AgentChild, ExecutorError> {
    let guest = Guest::from_host(session_id(&policy)?)?;
    guest
        .verify()
        .await
        .map_err(|e| Error::other(format!("cloud runsc verification failed: {e}")))?;
    guest
        .start(invocation, cwd, &policy, stdio)
        .await
        .map_err(|e| Error::new(e.kind(), format!("cloud runsc launch refused: {e}")).into())
}

impl Guest {
    async fn start(
        &self,
        invocation: Invocation,
        cwd: Option<&Path>,
        policy: &EnvPolicy,
        stdio: StdioPlan,
    ) -> io::Result<AgentChild> {
        let config = self.config(&invocation, cwd, policy)?;
        let Some(cli @ ("claude" | "codex")) = cli_name(&invocation) else {
            return self.launch(config, stdio, None);
        };
        let (login, status): (&[&str], &[&str]) = match cli {
            "claude" => (
                &["auth", "login", "--claudeai"],
                &["auth", "status", "--json"],
            ),
            _ => (&["login", "--device-auth"], &["login", "status"]),
        };
        if invocation.args == login || invocation.args == status {
            let lock = CliStartLock::acquire(&self.root, cli, false).await?;
            return self.launch(config, stdio, Some(lock));
        }
        if invocation.args.iter().any(|arg| arg == "login") {
            return Err(invalid("unsupported login arguments"));
        }

        // Check auth inside the same session boundary, under the start lock.
        // Never copy status text, URLs or credentials into diagnostics.
        let lock = CliStartLock::acquire(&self.root, cli, true).await?;
        let probe = Invocation {
            program: cli.into(),
            args: status.iter().map(|arg| (*arg).to_owned()).collect(),
        };
        let probe = self.config(&probe, None, policy)?;
        let child = self.launch(probe, StdioPlan::output(), Some(lock))?;
        let result = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output())
            .await
            .map_err(|_| invalid("runsc account check timed out"))??;
        if !result.status.success()
            || (cli == "claude"
                && !serde_json::from_slice::<Value>(&result.stdout)
                    .is_ok_and(|body| body["loggedIn"] == true))
        {
            return Err(invalid("sandboxed CLI account check failed"));
        }
        self.launch(config, stdio, None)
    }
}

#[cfg(test)]
mod tests;
