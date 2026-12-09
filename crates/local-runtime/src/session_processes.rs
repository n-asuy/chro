//! Stops background processes left by this server instance's sessions.
//!
//! Agents inherit a fresh `CHRO_SERVER_INSTANCE` (the server's runtime UUID)
//! alongside `CHRO_RUNTIME_FILE` and `CHRO_SESSION`. Runtime paths alone are
//! shared across restarts and products and are never ownership evidence.
//! Explicit foreign markers are traversal boundaries; unmarked or unreadable
//! descendants can be claimed through a marked ancestor. Every signal requires
//! fresh ownership and start-time evidence, including the claimed ancestry,
//! and excludes this server's tree (live agents and managed terminals).
//!
//! After a server crash, its orphan processes are deliberately left running:
//! a replacement server has a new instance id and must never adopt them.
//! They require manual cleanup by their owner.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use db::{
    models::task::{SessionActivity, TaskRecord},
    DBService,
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System, UpdateKind};
use tokio::sync::Notify;
use tracing::{debug, info, warn};

use executors::env::RUNTIME_FILE_ENV;
pub(crate) use executors::env::SESSION_ENV;
/// The fresh server runtime UUID, exported before any agent can start.
pub(crate) const SERVER_INSTANCE_ENV: &str = "CHRO_SERVER_INSTANCE";

const SWEEP_INTERVAL: Duration = Duration::from_secs(5 * 60);
const IDLE_GRACE: Duration = Duration::from_secs(30 * 60);
const TERMINATE_GRACE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
struct Owner {
    runtime_file: OsString,
    instance: OsString,
    server: Pid,
}

#[cfg(test)]
impl Owner {
    fn from_env() -> Option<Self> {
        let runtime_file = std::env::var_os(RUNTIME_FILE_ENV).filter(|s| !s.is_empty())?;
        let instance = std::env::var_os(SERVER_INSTANCE_ENV).filter(|s| !s.is_empty())?;
        Some(Self {
            runtime_file,
            instance,
            server: Pid::from_u32(std::process::id()),
        })
    }
}

/// Foreign is distinct from absent/unreadable: never walk through it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Marker {
    Unmarked,
    Owned(Option<String>),
    Foreign,
}

/// One running process as the sweep sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProcessEntry {
    pid: Pid,
    parent: Option<Pid>,
    start_time: u64,
    name: String,
    marker: Marker,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionProcess {
    pid: Pid,
    start_time: u64,
    session: String,
    name: String,
    /// Target through nearest marked session ancestor, inclusive. Reparenting
    /// or reuse of an unreadable helper's owner must invalidate the claim.
    ownership_chain: Vec<(Pid, u64)>,
}

fn marker_of(environ: &[OsString], owner: &Owner) -> Marker {
    let mut session = None;
    let mut runtime = false;
    let mut instance = false;
    for entry in environ {
        // Compare OS bytes so a non-UTF-8 foreign path cannot look unmarked.
        let bytes = entry.as_encoded_bytes();
        let Some(eq) = bytes.iter().position(|b| *b == b'=') else {
            continue;
        };
        let (key, value) = (&bytes[..eq], &bytes[eq + 1..]);
        if key == RUNTIME_FILE_ENV.as_bytes() {
            if value != owner.runtime_file.as_encoded_bytes() {
                return Marker::Foreign;
            }
            runtime = true;
        } else if key == SERVER_INSTANCE_ENV.as_bytes() {
            if value != owner.instance.as_encoded_bytes() {
                return Marker::Foreign;
            }
            instance = true;
        } else if key == SESSION_ENV.as_bytes() {
            session = std::str::from_utf8(value)
                .ok()
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
    }
    if runtime && instance {
        Marker::Owned(session)
    } else {
        Marker::Unmarked
    }
}

fn claim(entries: &[ProcessEntry], server: Pid) -> Vec<SessionProcess> {
    let by_pid: HashMap<Pid, &ProcessEntry> =
        entries.iter().map(|entry| (entry.pid, entry)).collect();
    entries
        .iter()
        .filter_map(|entry| claim_one(entry.pid, &by_pid, server))
        .collect()
}

fn claim_one(
    pid: Pid,
    by_pid: &HashMap<Pid, &ProcessEntry>,
    server: Pid,
) -> Option<SessionProcess> {
    let entry = *by_pid.get(&pid)?;
    let mut session = None;
    let mut chain = Vec::new();
    let mut ownership_chain = Vec::new();
    let mut seen = HashSet::new();
    let mut current = Some(entry);
    while let Some(process) = current {
        if process.pid == server || process.parent == Some(server) || !seen.insert(process.pid) {
            return None;
        }
        chain.push((process.pid, process.start_time));
        match &process.marker {
            Marker::Foreign => return None,
            Marker::Owned(Some(key)) if session.is_none() => {
                session = Some(key.clone());
                ownership_chain.clone_from(&chain);
            }
            _ => {}
        }
        // Continue above the owner to exclude the server's entire tree and
        // explicit foreign boundaries even above a locally marked child.
        current = match process.parent {
            // init/kernel roots need not be included in a process snapshot.
            Some(parent) if parent.as_u32() <= 1 => by_pid.get(&parent).copied(),
            Some(parent) => Some(*by_pid.get(&parent)?),
            None if process.pid.as_u32() <= 1 => None,
            // Missing parent metadata cannot establish the server exclusion.
            None => return None,
        };
    }
    Some(SessionProcess {
        pid,
        start_time: entry.start_time,
        session: session?,
        name: entry.name.clone(),
        ownership_chain,
    })
}

/// Whether a session's background processes should be stopped. `None` is a
/// session that no longer exists.
pub(crate) fn should_stop(activity: Option<SessionActivity>, grace: Duration) -> bool {
    match activity {
        None => true,
        Some(activity) if activity.running => false,
        Some(activity) => activity.closed || activity.idle >= grace,
    }
}

/// Always discard sysinfo's cache: an exec may change markers without
/// changing pid/start time. Refresh all parents as well as the target.
fn snapshot(system: &mut System, owner: &Owner) -> Vec<ProcessEntry> {
    *system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::new().with_environ(UpdateKind::Always),
    );
    system
        .processes()
        .iter()
        // Linux also lists threads here. Signal and revalidate the owning
        // process once, rather than treating its workers as separate agents.
        .filter(|(_, process)| process.thread_kind().is_none())
        .map(|(pid, process)| ProcessEntry {
            pid: *pid,
            parent: process.parent(),
            start_time: process.start_time(),
            name: process.name().to_string_lossy().into_owned(),
            marker: marker_of(process.environ(), owner),
        })
        .collect()
}

fn find_session_processes(system: &mut System, owner: &Owner) -> Vec<SessionProcess> {
    claim(&snapshot(system, owner), owner.server)
}

fn still_owned(target: &SessionProcess, entries: &[ProcessEntry], server: Pid) -> bool {
    let by_pid = entries.iter().map(|p| (p.pid, p)).collect();
    claim_one(target.pid, &by_pid, server).as_ref() == Some(target)
}

/// Refresh immediately before EACH signal, including SIGKILL. No fallback
/// from a failed SIGTERM to an unchecked kill is allowed.
fn signal_living(
    system: &mut System,
    targets: &[SessionProcess],
    owner: &Owner,
    signal: Signal,
) -> Vec<SessionProcess> {
    let mut signalled = Vec::new();
    for target in targets {
        let fresh = snapshot(system, owner);
        if !still_owned(target, &fresh, owner.server) {
            continue;
        }
        if system.process(target.pid).and_then(|p| p.kill_with(signal)) == Some(true) {
            signalled.push(target.clone());
        }
    }
    signalled
}

/// Where a running process works: its directory, its executable and its
/// arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProcessLocation {
    pub pid: Pid,
    pub name: String,
    pub cwd: Option<PathBuf>,
    pub exe: Option<PathBuf>,
    pub cmd: Vec<OsString>,
}

impl ProcessLocation {
    /// Whether the process works in, runs from, or names a path inside one
    /// of `roots`.
    pub(crate) fn uses(&self, roots: &[PathBuf]) -> bool {
        let inside = |path: &Path| roots.iter().any(|root| path.starts_with(root));
        self.cwd.as_deref().is_some_and(inside)
            || self.exe.as_deref().is_some_and(inside)
            || self.cmd.iter().any(|arg| {
                let arg = arg.to_string_lossy();
                roots
                    .iter()
                    .any(|root| mentions_path(&arg, &root.to_string_lossy()))
            })
    }
}

/// Whether `arg` contains `root` as a whole path (`/a/b` in `--dir=/a/b/c`,
/// not in `/a/bc`).
fn mentions_path(arg: &str, root: &str) -> bool {
    !root.is_empty()
        && arg.match_indices(root).any(|(at, _)| {
            arg[at + root.len()..]
                .chars()
                .next()
                .is_none_or(|next| matches!(next, '/' | '"' | '\'' | ' ' | ':' | ',' | ';'))
        })
}

/// The processes working in `root`, by their directory, executable or
/// arguments. Any process counts, this server's own children included: a
/// terminal open in a worktree is a reason to keep it.
pub(crate) fn processes_using(system: &mut System, root: &Path) -> Vec<ProcessLocation> {
    // A worktree is recorded under whichever spelling created it, while the
    // kernel reports resolved paths (`/private/var` for `/var` on macOS).
    let mut roots = vec![root.to_path_buf()];
    if let Ok(resolved) = root.canonicalize() {
        if resolved != root {
            roots.push(resolved);
        }
    }
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::new()
            .with_cwd(UpdateKind::Always)
            .with_exe(UpdateKind::Always)
            .with_cmd(UpdateKind::Always),
    );
    let own = Pid::from_u32(std::process::id());
    system
        .processes()
        .iter()
        .filter(|(pid, process)| **pid != own && process.thread_kind().is_none())
        .map(|(pid, process)| ProcessLocation {
            pid: *pid,
            name: process.name().to_string_lossy().into_owned(),
            cwd: process.cwd().map(Path::to_path_buf),
            exe: process.exe().map(Path::to_path_buf),
            cmd: process.cmd().to_vec(),
        })
        .filter(|location| location.uses(&roots))
        .collect()
}

fn stop_processes(
    system: &mut System,
    processes: &[SessionProcess],
    owner: &Owner,
    grace: Duration,
) -> usize {
    let terminated = signal_living(system, processes, owner, Signal::Term);
    if terminated.is_empty() {
        return 0;
    }
    std::thread::sleep(grace);
    let forced = signal_living(system, &terminated, owner, Signal::Kill).len();
    if forced > 0 {
        debug!(forced, "killed session processes that ignored SIGTERM");
    }
    terminated.len()
}

/// One sweep: find this server's session processes and stop those whose
/// session is done with them. Returns how many were stopped.
async fn sweep(db: &DBService, system: &mut System, owner: &Owner) -> anyhow::Result<usize> {
    let found = tokio::task::block_in_place(|| find_session_processes(system, owner));
    if found.is_empty() {
        return Ok(0);
    }

    let mut verdicts: HashMap<String, bool> = HashMap::new();
    for process in &found {
        if verdicts.contains_key(&process.session) {
            continue;
        }
        let activity = TaskRecord::find_session_activity(db.pool(), &process.session).await?;
        verdicts.insert(process.session.clone(), should_stop(activity, IDLE_GRACE));
    }

    let doomed: Vec<SessionProcess> = found
        .into_iter()
        .filter(|process| verdicts[&process.session])
        .collect();
    if doomed.is_empty() {
        return Ok(0);
    }
    for process in &doomed {
        info!(
            pid = %process.pid,
            name = %process.name,
            session = %process.session,
            "stopping a process left behind by a session"
        );
    }
    Ok(tokio::task::block_in_place(|| {
        stop_processes(system, &doomed, owner, TERMINATE_GRACE)
    }))
}

type SweepReply = tokio::sync::oneshot::Sender<anyhow::Result<usize>>;

#[derive(Clone, Default)]
pub(crate) struct SessionSweeper {
    wake: Arc<Notify>,
    requests: Arc<std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedSender<SweepReply>>>>,
}

impl SessionSweeper {
    pub(crate) fn wake(&self) {
        self.wake.notify_one();
    }
    /// Request a completed sweep from the registered owner. A library runtime
    /// without an explicit owner has no sweeper and cannot adopt inherited markers.
    pub(crate) async fn sweep_now(&self) -> anyhow::Result<Option<usize>> {
        let sender = self.requests.lock().unwrap().clone();
        let Some(sender) = sender else {
            return Ok(None);
        };
        let (reply, received) = tokio::sync::oneshot::channel();
        sender
            .send(reply)
            .map_err(|_| anyhow::anyhow!("session sweeper stopped"))?;
        Ok(Some(received.await.map_err(|_| {
            anyhow::anyhow!("session sweeper stopped")
        })??))
    }
    pub(crate) fn spawn(&self, db: DBService, runtime_file: &std::path::Path, instance: &str) {
        // The server passes its freshly generated identity explicitly. A library
        // bootstrap must never adopt markers inherited from a parent server.
        let owner = Owner {
            runtime_file: runtime_file.as_os_str().to_owned(),
            instance: instance.into(),
            server: Pid::from_u32(std::process::id()),
        };
        let wake = Arc::clone(&self.wake);
        let (send, mut requests) = tokio::sync::mpsc::unbounded_channel();
        *self.requests.lock().unwrap() = Some(send);
        tokio::spawn(async move {
            let mut system = System::new();
            let mut interval = tokio::time::interval(SWEEP_INTERVAL);
            loop {
                let reply = tokio::select! {
                    _ = interval.tick() => None,
                    () = wake.notified() => None,
                    Some(reply) = requests.recv() => Some(reply),
                };
                let result = sweep(&db, &mut system, &owner).await;
                match &result {
                    Ok(0) => {}
                    Ok(stopped) => info!(stopped, "stopped processes left behind by sessions"),
                    Err(err) => warn!(error = %err, "session process sweep failed"),
                }
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    fn location(cwd: Option<&str>, exe: Option<&str>, cmd: &[&str]) -> ProcessLocation {
        ProcessLocation {
            pid: Pid::from_u32(7),
            name: "node".into(),
            cwd: cwd.map(PathBuf::from),
            exe: exe.map(PathBuf::from),
            cmd: cmd.iter().map(OsString::from).collect(),
        }
    }

    const WORKTREE: &str = "/wt/ch/964b-task";

    #[test]
    fn a_process_working_inside_a_worktree_uses_it() {
        let roots = [PathBuf::from(WORKTREE)];
        assert!(location(Some(WORKTREE), None, &[]).uses(&roots));
        assert!(location(Some("/wt/ch/964b-task/apps/web"), None, &[]).uses(&roots));
        assert!(location(None, Some("/wt/ch/964b-task/node_modules/.bin/vite"), &[]).uses(&roots));
        assert!(
            location(
                Some("/"),
                None,
                &["grep", "-r", "needle", "/wt/ch/964b-task/src"]
            )
            .uses(&roots),
            "a path argument inside the worktree"
        );
        assert!(
            location(
                Some("/"),
                None,
                &["chrome", "--user-data-dir=/wt/ch/964b-task/.profile"]
            )
            .uses(&roots),
            "a path inside an option value"
        );
    }

    #[test]
    fn a_process_elsewhere_or_in_a_sibling_does_not_use_it() {
        let roots = [PathBuf::from(WORKTREE)];
        assert!(!location(Some("/wt/ch/964b-task2"), None, &[]).uses(&roots));
        assert!(!location(
            Some("/wt/ch"),
            Some("/usr/bin/node"),
            &["node", "server.js"]
        )
        .uses(&roots));
        assert!(!location(None, None, &["ls", "/wt/ch/964b-taskforce"]).uses(&roots));
        assert!(!location(None, None, &[]).uses(&roots), "nothing readable");
    }

    use super::*;

    fn environ(entries: &[&str]) -> Vec<OsString> {
        entries.iter().map(OsString::from).collect()
    }

    const OURS: &str = "/data/chro/runtime.json";

    const INSTANCE: &str = "this-server";
    fn owner(runtime: &str, instance: &str) -> Owner {
        Owner {
            runtime_file: runtime.into(),
            instance: instance.into(),
            server: Pid::from_u32(u32::MAX - 1),
        }
    }

    #[test]
    fn a_process_belongs_to_a_session_only_when_this_server_started_it() {
        let ours = owner(OURS, INSTANCE);
        let marked = environ(&[
            "CHRO_SESSION=fix-login",
            "CHRO_RUNTIME_FILE=/data/chro/runtime.json",
            "CHRO_SERVER_INSTANCE=this-server",
        ]);
        assert_eq!(
            marker_of(&marked, &ours),
            Marker::Owned(Some("fix-login".into()))
        );
        assert_eq!(marker_of(&[], &ours), Marker::Unmarked);
        assert_eq!(
            marker_of(&environ(&["CHRO_SESSION=fix-login"]), &ours),
            Marker::Unmarked
        );
        assert_eq!(
            marker_of(
                &environ(&["CHRO_RUNTIME_FILE=/data/chro/runtime.json"]),
                &ours
            ),
            Marker::Unmarked
        );
        for foreign in [
            "CHRO_RUNTIME_FILE=/foreign/runtime.json",
            "CHRO_SERVER_INSTANCE=previous",
        ] {
            let mut env = marked.clone();
            env.push(foreign.into());
            assert_eq!(marker_of(&env, &ours), Marker::Foreign);
        }
        assert_eq!(
            marker_of(
                &environ(&[
                    "CHRO_SESSION=",
                    "CHRO_RUNTIME_FILE=/data/chro/runtime.json",
                    "CHRO_SERVER_INSTANCE=this-server"
                ]),
                &ours
            ),
            Marker::Owned(None)
        );
    }

    fn entry(pid: u32, parent: Option<u32>, session: Option<&str>) -> ProcessEntry {
        ProcessEntry {
            pid: Pid::from_u32(pid),
            parent: parent.map(Pid::from_u32),
            start_time: u64::from(pid),
            name: format!("p{pid}"),
            marker: session
                .map(|s| Marker::Owned(Some(s.into())))
                .unwrap_or(Marker::Unmarked),
        }
    }

    fn claimed(entries: &[ProcessEntry], server: u32) -> Vec<(u32, String)> {
        let mut claimed: Vec<(u32, String)> = claim(entries, Pid::from_u32(server))
            .into_iter()
            .map(|process| (process.pid.as_u32(), process.session))
            .collect();
        claimed.sort();
        claimed
    }

    #[test]
    fn an_orphaned_session_process_and_its_unreadable_descendants_are_claimed() {
        // init(1) ─ dev server (10, marked) ─ helper (11, environment unreadable)
        //        ─ unrelated (20)
        let entries = [
            entry(1, None, None),
            entry(10, Some(1), Some("fix-login")),
            entry(11, Some(10), None),
            entry(20, Some(1), None),
        ];
        assert_eq!(
            claimed(&entries, 99),
            vec![(10, "fix-login".to_string()), (11, "fix-login".to_string())]
        );
    }

    #[test]
    fn a_process_keeps_its_own_session_under_another_sessions_process() {
        let entries = [
            entry(1, None, None),
            entry(10, Some(1), Some("outer")),
            entry(11, Some(10), Some("inner")),
        ];
        assert_eq!(
            claimed(&entries, 99),
            vec![(10, "outer".to_string()), (11, "inner".to_string())]
        );
    }

    #[test]
    fn nothing_under_the_server_is_claimed() {
        // server(5) ─ agent (6, marked) ─ dev server (7, marked)
        let entries = [
            entry(1, None, None),
            entry(5, Some(1), None),
            entry(6, Some(5), Some("fix-login")),
            entry(7, Some(6), Some("fix-login")),
        ];
        assert!(claimed(&entries, 5).is_empty());
    }

    #[test]
    fn a_parent_cycle_does_not_hang_the_claim() {
        let entries = [entry(10, Some(11), Some("loop")), entry(11, Some(10), None)];
        assert!(claimed(&entries, 99).is_empty());
    }

    fn foreign(pid: u32, parent: u32, variable: &str) -> ProcessEntry {
        let mut p = entry(pid, Some(parent), None);
        p.marker = marker_of(
            &environ(&["CHRO_SESSION=closed", variable]),
            &owner(OURS, INSTANCE),
        );
        p
    }

    #[test]
    fn regression_explicit_foreign_child_is_a_boundary() {
        for variable in [
            "CHRO_RUNTIME_FILE=/foreign/runtime.json",
            "CHRO_SERVER_INSTANCE=foreign",
        ] {
            let entries = [
                entry(10, Some(1), Some("closed")),
                foreign(11, 10, variable),
                entry(12, Some(11), None),
            ];
            assert_eq!(claimed(&entries, 99), vec![(10, "closed".into())]);
        }
    }

    #[test]
    fn regression_previous_instance_orphan_is_not_claimed() {
        let mut old = entry(20, Some(1), None);
        old.marker = marker_of(
            &environ(&[
                "CHRO_SESSION=closed",
                "CHRO_RUNTIME_FILE=/data/chro/runtime.json",
                "CHRO_SERVER_INSTANCE=previous-server",
            ]),
            &owner(OURS, INSTANCE),
        );
        assert!(claimed(&[old, entry(21, Some(20), None)], 99).is_empty());
    }

    #[test]
    fn direct_foreign_process_and_managed_terminal_are_excluded() {
        let entries = [
            entry(99, Some(1), Some("closed")),
            foreign(30, 1, "CHRO_SERVER_INSTANCE=foreign"),
            entry(40, Some(99), Some("closed")),
            entry(41, Some(40), None),
        ];
        assert!(claimed(&entries, 99).is_empty());
        // The server can be unreadable or absent from the process map.
        assert!(claimed(&entries[2..], 99).is_empty());
    }

    #[test]
    fn incomplete_ancestry_cannot_bypass_the_server_tree_exclusion() {
        for parent in [None, Some(50)] {
            assert!(claimed(&[entry(10, parent, Some("closed"))], 99).is_empty());
        }
        let entries = [
            entry(10, Some(50), Some("closed")),
            entry(11, Some(10), None),
        ];
        assert!(claimed(&entries, 99).is_empty());
    }

    #[test]
    fn pre_signal_recheck_rejects_changed_markers_ancestry_and_pid_reuse() {
        let entries = vec![
            entry(10, Some(1), Some("closed")),
            entry(11, Some(10), None),
        ];
        let targets = claim(&entries, Pid::from_u32(99));
        for target in &targets {
            assert!(still_owned(target, &entries, Pid::from_u32(99)));
        }
        for index in 0..entries.len() {
            let mut changed = entries.clone();
            changed[index].start_time += 1;
            assert!(!still_owned(&targets[1], &changed, Pid::from_u32(99)));
            let mut changed = entries.clone();
            changed[index].marker = Marker::Foreign;
            assert!(!still_owned(&targets[1], &changed, Pid::from_u32(99)));
        }
        let mut changed = entries.clone();
        changed[1].parent = Some(Pid::from_u32(1));
        assert!(!still_owned(&targets[1], &changed, Pid::from_u32(99)));
        let mut changed = entries.clone();
        changed[0].parent = Some(Pid::from_u32(99));
        assert!(!still_owned(&targets[1], &changed, Pid::from_u32(99)));
        let mut changed = entries.clone();
        changed[0].marker = Marker::Owned(Some("new-session".into()));
        assert!(!still_owned(&targets[1], &changed, Pid::from_u32(99)));
        assert!(!still_owned(&targets[0], &[], Pid::from_u32(99)));
    }

    fn activity(running: bool, closed: bool, idle_minutes: u64) -> Option<SessionActivity> {
        Some(SessionActivity {
            running,
            closed,
            idle: Duration::from_secs(idle_minutes * 60),
        })
    }

    #[test]
    fn a_running_session_keeps_its_processes_even_when_closed() {
        let grace = Duration::from_secs(30 * 60);
        assert!(!should_stop(activity(true, false, 600), grace));
        assert!(!should_stop(activity(true, true, 600), grace));
    }

    #[test]
    fn an_idle_session_keeps_its_processes_through_the_grace() {
        let grace = Duration::from_secs(30 * 60);
        assert!(!should_stop(activity(false, false, 29), grace));
        assert!(should_stop(activity(false, false, 30), grace));
    }

    #[test]
    fn a_closed_or_deleted_session_releases_its_processes_at_once() {
        let grace = Duration::from_secs(30 * 60);
        assert!(should_stop(activity(false, true, 0), grace));
        assert!(should_stop(None, grace));
    }

    /// Explicit opt-in: the driver supplies a temporary database and fresh
    /// owner markers and creates only headless HTTP fixtures.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn headless_ownership_experiment() {
        let path = std::env::var_os("CHRO_SWEEPER_EXPERIMENT_DB").expect("temporary database");
        let db = DBService::new_with_path(path).await.unwrap();
        let owner = Owner::from_env().expect("explicit experiment ownership");
        let stopped = sweep(&db, &mut System::new(), &owner).await.unwrap();
        println!("one sweep delivered SIGTERM to {stopped} process(es)");
        assert_eq!(stopped, 1);
    }

    /// Not a test: the process the tests below spawn. It is this test binary
    /// rather than a system program, because macOS hides the environment of
    /// Apple's own binaries from other processes.
    #[test]
    #[ignore]
    fn session_process_stand_in() {
        if std::env::var_os(STAND_IN_ENV).is_some() {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    const STAND_IN_ENV: &str = "CHRO_SESSION_PROCESS_STAND_IN";

    #[cfg(unix)]
    mod processes {
        use super::*;
        use std::process::{Child, Stdio};

        struct Spawned {
            pid: Pid,
            start_time: u64,
            child: Option<Child>,
        }
        impl Spawned {
            fn alive(&mut self) -> bool {
                if let Some(child) = &mut self.child {
                    return child.try_wait().unwrap().is_none();
                }
                let mut system = System::new();
                system.refresh_processes(ProcessesToUpdate::Some(&[self.pid]), true);
                system.process(self.pid).is_some_and(|p| {
                    p.start_time() == self.start_time
                        && p.status() != sysinfo::ProcessStatus::Zombie
                })
            }
        }
        impl Drop for Spawned {
            fn drop(&mut self) {
                if self.alive() {
                    let _ = nix::sys::signal::kill(
                        nix::unistd::Pid::from_raw(self.pid.as_u32() as i32),
                        nix::sys::signal::Signal::SIGKILL,
                    );
                }
                if let Some(child) = &mut self.child {
                    let _ = child.wait();
                }
            }
        }

        fn spawn_stand_in(session: &str, runtime_file: &str) -> Spawned {
            spawn_stand_in_impl(session, runtime_file, true)
        }

        fn spawn_stand_in_impl(session: &str, runtime_file: &str, detached: bool) -> Spawned {
            spawn_stand_in_at(session, runtime_file, detached, None)
        }

        fn spawn_stand_in_at(
            session: &str,
            runtime_file: &str,
            detached: bool,
            cwd: Option<&Path>,
        ) -> Spawned {
            let exe = std::env::current_exe().unwrap();
            let args = [
                "--exact",
                "session_processes::tests::session_process_stand_in",
                "--ignored",
                "--test-threads=1",
            ];
            let mut command = if detached {
                // A stub agent exits after starting a new-session orphan, so
                // foreign markers in the test runner's ancestors cannot leak
                // into the fixture's ownership ancestry.
                let mut cmd = process::std_command("python3");
                cmd.args(["-c", "import subprocess,sys; p=subprocess.Popen(sys.argv[1:], start_new_session=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL); print(p.pid)"]);
                cmd.arg(&exe).args(args);
                cmd
            } else {
                let mut cmd = process::std_command(&exe);
                cmd.args(args);
                cmd
            };
            if let Some(cwd) = cwd {
                command.current_dir(cwd);
            }
            command
                .env(STAND_IN_ENV, "1")
                .env(SESSION_ENV, session)
                .env(RUNTIME_FILE_ENV, runtime_file)
                .env(SERVER_INSTANCE_ENV, INSTANCE)
                .stderr(Stdio::null());
            let (pid, child) = if detached {
                let output = command.output().expect("stub agent");
                assert!(output.status.success());
                (
                    String::from_utf8(output.stdout)
                        .unwrap()
                        .trim()
                        .parse::<u32>()
                        .unwrap(),
                    None,
                )
            } else {
                let child = command.stdout(Stdio::null()).spawn().expect("stand-in");
                (child.id(), Some(child))
            };
            std::thread::sleep(Duration::from_millis(300));
            let pid = Pid::from_u32(pid);
            let mut system = System::new();
            system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
            let start_time = system.process(pid).expect("running stand-in").start_time();
            Spawned {
                pid,
                start_time,
                child,
            }
        }

        fn unique_runtime_file() -> String {
            format!(
                "/tmp/chro-session-processes-{}/runtime.json",
                uuid::Uuid::new_v4()
            )
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn current_process_threads_are_not_worktree_users() {
            let (ready_tx, ready_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                ready_tx.send(()).unwrap();
                let _ = release_rx.recv();
            });
            ready_rx.recv().unwrap();

            // Linux exposes thread ids alongside process ids. Even a worker
            // using the executable's directory belongs to this process and
            // must not keep a worktree alive on its own account.
            let own_ids: HashSet<Pid> = std::fs::read_dir("/proc/self/task")
                .unwrap()
                .map(|entry| {
                    let tid = entry.unwrap().file_name();
                    Pid::from_u32(tid.to_str().unwrap().parse().unwrap())
                })
                .collect();
            assert!(own_ids.len() > 1, "fixture has a live worker thread");
            let exe = std::env::current_exe().unwrap();
            let using = processes_using(&mut System::new(), exe.parent().unwrap());
            drop(release_tx);
            worker.join().unwrap();

            assert!(
                using.iter().all(|process| !own_ids.contains(&process.pid)),
                "the current process and its threads must be excluded: {using:?}"
            );
        }

        #[test]
        fn finds_a_process_by_the_directory_it_works_in() {
            let worktree = tempfile::tempdir().unwrap();
            let elsewhere = tempfile::tempdir().unwrap();
            let inside = spawn_stand_in_at(
                "dev-server",
                &unique_runtime_file(),
                false,
                Some(worktree.path()),
            );
            let _outside = spawn_stand_in_at(
                "dev-server",
                &unique_runtime_file(),
                false,
                Some(elsewhere.path()),
            );
            let using = processes_using(&mut System::new(), worktree.path());
            let pids: Vec<_> = using.iter().map(|process| process.pid).collect();
            assert_eq!(pids, vec![inside.pid], "found {using:?}");
        }

        #[test]
        fn finds_processes_by_the_session_and_server_in_their_environment() {
            let runtime_file = unique_runtime_file();
            let ours = spawn_stand_in("dev-server", &runtime_file);
            let foreign = spawn_stand_in("dev-server", &unique_runtime_file());
            let mut system = System::new();

            let found = find_session_processes(&mut system, &owner(&runtime_file, INSTANCE));

            let pids: Vec<u32> = found.iter().map(|p| p.pid.as_u32()).collect();
            assert_eq!(pids, vec![ours.pid.as_u32()], "found {found:?}");
            assert_eq!(found[0].session, "dev-server");
            drop(foreign);
        }

        #[test]
        fn leaves_alone_processes_still_under_the_server() {
            let runtime_file = unique_runtime_file();
            let _child = spawn_stand_in_impl("dev-server", &runtime_file, false);
            let mut system = System::new();

            let found = find_session_processes(
                &mut system,
                &Owner {
                    server: Pid::from_u32(std::process::id()),
                    ..owner(&runtime_file, INSTANCE)
                },
            );

            assert!(found.is_empty(), "found {found:?}");
        }

        #[test]
        fn stopping_terminates_the_found_processes() {
            let runtime_file = unique_runtime_file();
            let mut child = spawn_stand_in("dev-server", &runtime_file);
            let mut system = System::new();
            let found = find_session_processes(&mut system, &owner(&runtime_file, INSTANCE));
            assert_eq!(found.len(), 1);

            stop_processes(
                &mut system,
                &found,
                &owner(&runtime_file, INSTANCE),
                Duration::from_millis(200),
            );

            assert!(!child.alive(), "stand-in must terminate");
        }

        #[test]
        fn regression_pre_signal_rechecks_ownership() {
            let runtime_file = unique_runtime_file();
            let mut child = spawn_stand_in("closed", &runtime_file);
            let mut system = System::new();
            let stale = find_session_processes(&mut system, &owner(&runtime_file, INSTANCE));
            assert_eq!(stale.len(), 1);
            let foreign_owner = owner(&runtime_file, "replacement-server");
            for signal in [Signal::Term, Signal::Kill] {
                assert!(signal_living(&mut system, &stale, &foreign_owner, signal).is_empty());
                assert!(child.alive());
            }
        }

        #[test]
        fn exec_to_a_foreign_instance_between_term_and_kill_is_not_signalled_again() {
            let runtime_file = unique_runtime_file();
            let owner = owner(&runtime_file, INSTANCE);
            let dir = tempfile::tempdir().unwrap();
            let ready = dir.path().join("ready");
            let changed = dir.path().join("changed");
            let script = r#"
import os,signal,sys,time
ready,changed=sys.argv[1:]
def foreign_exec(*args):
    env=dict(os.environ, CHRO_SERVER_INSTANCE='foreign-after-exec')
    os.execve(sys.executable, [sys.executable, '-c', 'import pathlib,sys,time; pathlib.Path(sys.argv[1]).touch(); time.sleep(60)', changed], env)
signal.signal(signal.SIGTERM, foreign_exec)
open(ready,'w').close()
time.sleep(60)
"#;
            let output = process::std_command("python3").args(["-c", "import subprocess,sys; p=subprocess.Popen([sys.executable, '-c', *sys.argv[1:]], start_new_session=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL); print(p.pid)"])
                .arg(script).arg(&ready).arg(&changed)
                .env(SESSION_ENV, "closed").env(RUNTIME_FILE_ENV, &runtime_file).env(SERVER_INSTANCE_ENV, INSTANCE)
                .output().unwrap();
            assert!(output.status.success());
            let pid = Pid::from_u32(
                String::from_utf8(output.stdout)
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap(),
            );
            let mut system = System::new();
            system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
            let mut child = Spawned {
                pid,
                start_time: system.process(pid).unwrap().start_time(),
                child: None,
            };
            wait_for(&ready);
            let found = find_session_processes(&mut system, &owner);
            assert_eq!(found.len(), 1);
            assert_eq!(
                signal_living(&mut system, &found, &owner, Signal::Term).len(),
                1
            );
            wait_for(&changed);
            system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
            assert_eq!(
                system.process(pid).unwrap().start_time(),
                found[0].start_time,
                "exec keeps pid/start time"
            );
            for signal in [Signal::Term, Signal::Kill] {
                assert!(signal_living(&mut system, &found, &owner, signal).is_empty());
                assert!(child.alive(), "foreign exec must survive");
            }
        }

        fn wait_for(path: &std::path::Path) {
            for _ in 0..100 {
                if path.exists() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("fixture did not create {}", path.display());
        }

        #[test]
        fn a_reused_pid_is_not_signalled() {
            let runtime_file = unique_runtime_file();
            let mut child = spawn_stand_in("dev-server", &runtime_file);
            let mut system = System::new();
            let mut found = find_session_processes(&mut system, &owner(&runtime_file, INSTANCE));
            assert_eq!(found.len(), 1);
            found[0].start_time += 1;

            stop_processes(
                &mut system,
                &found,
                &owner(&runtime_file, INSTANCE),
                Duration::from_millis(200),
            );

            assert!(child.alive(), "the process must survive");
        }
    }
}
