//! Shared executor process creation and platform-aware CLI invocation.
//!
//! A resolved CLI path is not always directly spawnable. On Windows,
//! `CreateProcessW` (which backs `std::process::Command`) can launch `.exe`
//! images but **not** batch shims (`.cmd` / `.bat`). npm-installed global CLIs
//! ship as `.cmd` shims, so a path the resolver correctly reports as "found"
//! fails to execute when spawned directly. Interactive terminals hide this
//! because the shell interprets the shim; a GUI app spawning it directly does
//! not.
//!
//! [`prepare_invocation`] normalizes a `(program, args)` pair for the host
//! platform. On non-Windows hosts, and for native `.exe` targets, it is the
//! identity. For a Windows batch shim it re-targets the invocation through the
//! command interpreter (`%ComSpec% /d /c <shim> <args...>`), passing the shim
//! and its arguments as separate argv entries so the standard library applies
//! its usual Windows argument quoting.
//!
//! Arguments carrying cmd.exe metacharacters (`& | < > ^ " % !`, CR, LF) are
//! **rejected**, not escaped: once the interpreter re-parses the reconstructed
//! command line, argument-level quoting alone cannot neutralize them safely.
//! Callers keep free-form text (prompts, diffs) out of argv — Claude receives
//! its prompt over stdin — so this rejection does not fire in practice and acts
//! as a guard rather than a limitation.

#[cfg(any(windows, test))]
use std::path::Path;
use std::path::PathBuf;

use command_group::AsyncGroupChild;

use crate::executors::ExecutorError;

use crate::{command::CommandParts, env::EnvPolicy};

/// Explicit stream ownership for both interactive agents and one-shot helpers.
pub struct StdioPlan {
    pub stdin: std::process::Stdio,
    pub stdout: std::process::Stdio,
    pub stderr: std::process::Stdio,
}

impl StdioPlan {
    pub fn piped() -> Self {
        Self {
            stdin: std::process::Stdio::piped(),
            stdout: std::process::Stdio::piped(),
            stderr: std::process::Stdio::piped(),
        }
    }

    pub fn output() -> Self {
        Self {
            stdin: std::process::Stdio::null(),
            ..Self::piped()
        }
    }

    pub fn rpc_helper() -> Self {
        Self {
            stderr: std::process::Stdio::null(),
            ..Self::piped()
        }
    }
}

pub(crate) fn cloud_guest() -> bool {
    std::env::var_os("CHRO_CLOUD_STATE_ROOT").is_some()
        || std::env::var_os("CHRO_CLOUD_GUEST_SANDBOX").is_some_and(|v| v != "0")
}

/// Keep host-only resources with the process group, including when ownership
/// moves from the CLI adapter to the runtime.
pub struct AgentChild {
    group: AsyncGroupChild,
    #[cfg(unix)]
    pub(crate) sandbox: Option<crate::sandbox::Lease>,
}

impl From<AsyncGroupChild> for AgentChild {
    fn from(group: AsyncGroupChild) -> Self {
        Self {
            group,
            #[cfg(unix)]
            sandbox: None,
        }
    }
}

impl std::ops::Deref for AgentChild {
    type Target = AsyncGroupChild;

    fn deref(&self) -> &Self::Target {
        &self.group
    }
}

impl std::ops::DerefMut for AgentChild {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.group
    }
}

impl AgentChild {
    pub async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        let status = self.group.wait().await?;
        #[cfg(unix)]
        if let Some(lease) = self.sandbox.take() {
            lease.finish(status)?;
        }
        Ok(status)
    }

    pub async fn wait_with_output(self) -> std::io::Result<std::process::Output> {
        let output = self.group.wait_with_output().await?;
        #[cfg(unix)]
        if let Some(lease) = self.sandbox {
            lease.finish(output.status)?;
        }
        Ok(output)
    }
}

/// Resolve a manifest-backed command (or an explicit base-command override)
/// and start it through the only executor process-creation boundary.
pub async fn spawn_agent(
    command: CommandParts,
    cwd: Option<&std::path::Path>,
    env: EnvPolicy,
    stdio: StdioPlan,
) -> Result<AgentChild, ExecutorError> {
    #[cfg(unix)]
    if cloud_guest() {
        return crate::sandbox::spawn(command.into_guest_invocation(), cwd, env, stdio).await;
    }
    let invocation = command.into_executable().await?;
    spawn_resolved(invocation, cwd, env, stdio).map(AgentChild::from)
}

/// Already-known executables, used by login-shell discovery to avoid calling
/// the resolver recursively. They still cross the same process boundary.
pub(crate) fn spawn_resolved(
    invocation: Invocation,
    cwd: Option<&std::path::Path>,
    env: EnvPolicy,
    stdio: StdioPlan,
) -> Result<command_group::AsyncGroupChild, ExecutorError> {
    if cloud_guest() {
        return Err(std::io::Error::other(
            "cloud sandbox requires a session, direct process execution refused",
        )
        .into());
    }
    let executable = invocation.program;
    let invocation = prepare_invocation(executable.clone(), invocation.args)?;
    let mut command = process::tokio_command(&invocation.program);
    command
        .args(invocation.args)
        .kill_on_drop(true)
        .stdin(stdio.stdin)
        .stdout(stdio.stdout)
        .stderr(stdio.stderr);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    env.apply(&mut command);
    // npm shims often keep their runtime beside the CLI. Use the original
    // executable's directory, rather than cmd.exe's, after shim normalization.
    if let Some(parent) = executable
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        let mut entries = vec![parent.to_path_buf()];
        let configured_path = command
            .as_std()
            .get_envs()
            .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case("PATH"))
            .map(|(_, value)| value.map(std::ffi::OsStr::to_owned));
        if let Some(path) = configured_path.unwrap_or_else(|| std::env::var_os("PATH")) {
            entries.extend(std::env::split_paths(&path));
        }
        if let Ok(path) = std::env::join_paths(entries) {
            command.env("PATH", path);
        }
    }
    process::group(&mut command)
        .kill_on_drop(true)
        .spawn()
        .map_err(ExecutorError::Io)
}

/// An executable and its arguments, also used for the normalized invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// Adjust a resolved `(program, args)` pair so it can be spawned on the host.
///
/// Identity on non-Windows hosts and for native Windows executables. Windows
/// batch shims (`.cmd` / `.bat`) are routed through the command interpreter.
pub fn prepare_invocation(
    program: PathBuf,
    args: Vec<String>,
) -> Result<Invocation, ExecutorError> {
    #[cfg(windows)]
    {
        if is_windows_batch_script(&program) {
            return wrap_for_cmd(&program, args, resolve_comspec());
        }
    }

    Ok(Invocation { program, args })
}

/// Whether `program` is a Windows batch shim that cannot be executed directly
/// via `CreateProcessW`. Classifies purely by extension so it is testable on
/// every host. Only reachable at runtime on Windows; compiled under `test`
/// everywhere so the cross-platform unit tests can exercise it.
#[cfg(any(windows, test))]
fn is_windows_batch_script(program: &Path) -> bool {
    program
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

/// cmd.exe metacharacters that argument quoting cannot safely neutralize once
/// the interpreter re-parses the command line.
#[cfg(any(windows, test))]
fn contains_unsafe_cmd_char(value: &str) -> bool {
    value.chars().any(|c| {
        matches!(
            c,
            '&' | '|' | '<' | '>' | '^' | '"' | '%' | '!' | '\r' | '\n'
        )
    })
}

/// Re-target a batch-shim invocation through the command interpreter.
///
/// Returns `%ComSpec% /d /c <program> <args...>` with the shim and its
/// arguments as separate argv entries. `/d` disables AutoRun commands. Rejects
/// any token carrying a cmd.exe metacharacter.
#[cfg(any(windows, test))]
fn wrap_for_cmd(
    program: &Path,
    args: Vec<String>,
    comspec: PathBuf,
) -> Result<Invocation, ExecutorError> {
    let program_str = program.to_string_lossy();
    if contains_unsafe_cmd_char(&program_str) {
        return Err(ExecutorError::UnsafeWindowsBatchArguments(
            program_str.into_owned(),
        ));
    }
    for arg in &args {
        if contains_unsafe_cmd_char(arg) {
            return Err(ExecutorError::UnsafeWindowsBatchArguments(arg.clone()));
        }
    }

    let mut wrapped = Vec::with_capacity(args.len() + 4);
    wrapped.push("/d".to_string());
    wrapped.push("/c".to_string());
    wrapped.push(program_str.into_owned());
    wrapped.extend(args);

    Ok(Invocation {
        program: comspec,
        args: wrapped,
    })
}

/// Locate the command interpreter from the process environment.
#[cfg(windows)]
fn resolve_comspec() -> PathBuf {
    comspec_from(std::env::var_os("ComSpec"), std::env::var_os("SystemRoot"))
}

/// Pure core of [`resolve_comspec`]: honor `ComSpec`, else derive
/// `<SystemRoot>\System32\cmd.exe`, falling back to `C:\Windows` when
/// `SystemRoot` is absent. Environment values are injected so this is testable
/// on every host.
#[cfg(any(windows, test))]
fn comspec_from(
    comspec: Option<std::ffi::OsString>,
    system_root: Option<std::ffi::OsString>,
) -> PathBuf {
    if let Some(comspec) = comspec {
        return PathBuf::from(comspec);
    }
    // Build with an explicit backslash rather than `Path::join`, whose
    // separator is host-dependent; this path is only ever spawned on Windows.
    let mut system_root = system_root.unwrap_or_else(|| std::ffi::OsString::from(r"C:\Windows"));
    system_root.push(r"\System32\cmd.exe");
    PathBuf::from(system_root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn every_policy_removes_owner_credentials_and_only_sessions_receive_identity() {
        use crate::env::{ExecutionEnv, RepoContext, SESSION_IDENTITY_ENV};
        let mut env = ExecutionEnv::new(RepoContext::default(), false, String::new());
        for key in ["CHRO_API_TOKEN", "CHRO_OWNER_TOKEN"]
            .into_iter()
            .chain(SESSION_IDENTITY_ENV)
        {
            env.insert(key, "profile-secret");
        }
        env.insert("NO_COLOR", "profile-color");
        for (policy, session, color) in [
            (EnvPolicy::session(&env), true, "profile-color"),
            (EnvPolicy::shared(&env), false, "profile-color"),
            (EnvPolicy::helper(), false, "default-color"),
        ] {
            let output = spawn_agent(
                CommandParts::new("/bin/sh".into(), vec!["-c".into(), "env".into()]),
                None,
                policy.defaults(&[("NO_COLOR", "default-color")]),
                StdioPlan::output(),
            )
            .await
            .unwrap()
            .wait_with_output()
            .await
            .unwrap();
            assert!(output.status.success());
            let vars: std::collections::HashMap<_, _> = std::str::from_utf8(&output.stdout)
                .unwrap()
                .lines()
                .filter_map(|line| line.split_once('='))
                .collect();
            for key in ["CHRO_API_TOKEN", "CHRO_OWNER_TOKEN"] {
                assert!(!vars.contains_key(key), "{key}");
            }
            for key in SESSION_IDENTITY_ENV {
                assert_eq!(
                    vars.get(key).copied(),
                    session.then_some("profile-secret"),
                    "{key}"
                );
            }
            assert_eq!(vars.get("NO_COLOR").copied(), Some(color));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn resolved_cli_directory_precedes_the_explicit_profile_path() {
        let output = spawn_agent(
            CommandParts::new(
                "/bin/sh".into(),
                vec!["-c".into(), r#"printf '%s' "$PATH""#.into()],
            ),
            None,
            EnvPolicy::helper().set("PATH", "/profile-bin"),
            StdioPlan::output(),
        )
        .await
        .unwrap()
        .wait_with_output()
        .await
        .unwrap();
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "/bin:/profile-bin"
        );
    }

    #[test]
    fn helper_identity_filter_is_case_insensitive_for_windows_environments() {
        let mut env =
            crate::env::ExecutionEnv::new(crate::env::RepoContext::default(), false, String::new());
        env.insert("chro_session_token", "secret");
        env.insert("chro_api_token", "secret");
        let mut command = process::tokio_command("agent");
        EnvPolicy::shared(&env).apply(&mut command);
        assert!(
            !command
                .as_std()
                .get_envs()
                .any(
                    |(key, value)| (key == "chro_session_token" || key == "chro_api_token")
                        && value.is_some()
                )
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn spawn_always_creates_a_process_group_and_kills_the_child_on_drop() {
        use nix::{
            sys::signal::kill,
            unistd::{Pid, getpgid},
        };
        let mut child = spawn_agent(
            CommandParts::new("/bin/sleep".into(), vec!["60".into()]),
            None,
            EnvPolicy::helper(),
            StdioPlan::output(),
        )
        .await
        .unwrap();
        let pid = Pid::from_raw(child.inner().id().unwrap() as i32);
        assert_eq!(getpgid(Some(pid)).unwrap(), pid);
        drop(child);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while kill(pid, None).is_ok() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("dropped helper must be killed and reaped");
    }

    fn comspec() -> PathBuf {
        PathBuf::from(r"C:\Windows\System32\cmd.exe")
    }

    #[test]
    fn detects_batch_shims_case_insensitively() {
        assert!(is_windows_batch_script(Path::new(r"C:\npm\claude.cmd")));
        assert!(is_windows_batch_script(Path::new(r"C:\npm\CLAUDE.CMD")));
        assert!(is_windows_batch_script(Path::new(r"C:\npm\claude.bat")));
    }

    #[test]
    fn native_executables_are_not_batch_shims() {
        assert!(!is_windows_batch_script(Path::new(
            r"C:\anthropic\claude.exe"
        )));
        assert!(!is_windows_batch_script(Path::new("/usr/local/bin/claude")));
        assert!(!is_windows_batch_script(Path::new("claude")));
    }

    #[test]
    fn wraps_batch_shim_through_interpreter() {
        let invocation = wrap_for_cmd(
            Path::new(r"C:\npm\claude.cmd"),
            vec!["--version".to_string()],
            comspec(),
        )
        .expect("safe args wrap");

        assert_eq!(invocation.program, comspec());
        assert_eq!(
            invocation.args,
            vec![
                "/d".to_string(),
                "/c".to_string(),
                r"C:\npm\claude.cmd".to_string(),
                "--version".to_string(),
            ]
        );
    }

    #[test]
    fn preserves_argument_order_and_spaces() {
        let invocation = wrap_for_cmd(
            Path::new(r"C:\npm\claude.cmd"),
            vec![
                "--settings".to_string(),
                r"C:\Users\Ada Lovelace\settings.json".to_string(),
            ],
            comspec(),
        )
        .expect("path with spaces is safe");

        assert_eq!(
            invocation.args,
            vec![
                "/d".to_string(),
                "/c".to_string(),
                r"C:\npm\claude.cmd".to_string(),
                "--settings".to_string(),
                r"C:\Users\Ada Lovelace\settings.json".to_string(),
            ]
        );
    }

    #[test]
    fn rejects_unsafe_metacharacters() {
        for unsafe_arg in ["a%PATH%b", "a!b", "a&b", "a|b", "a>b", "a<b", "a^b", "a\"b"] {
            let result = wrap_for_cmd(
                Path::new(r"C:\npm\claude.cmd"),
                vec![unsafe_arg.to_string()],
                comspec(),
            );
            assert!(
                matches!(result, Err(ExecutorError::UnsafeWindowsBatchArguments(_))),
                "expected rejection for {unsafe_arg:?}"
            );
        }
    }

    #[test]
    fn rejects_newlines_in_arguments() {
        let result = wrap_for_cmd(
            Path::new(r"C:\npm\claude.cmd"),
            vec!["line1\nline2".to_string()],
            comspec(),
        );
        assert!(matches!(
            result,
            Err(ExecutorError::UnsafeWindowsBatchArguments(_))
        ));
    }

    #[test]
    fn rejects_unsafe_characters_in_program_path() {
        let result = wrap_for_cmd(Path::new(r"C:\weird&dir\claude.cmd"), vec![], comspec());
        assert!(matches!(
            result,
            Err(ExecutorError::UnsafeWindowsBatchArguments(_))
        ));
    }

    #[test]
    fn comspec_honors_env_then_system_root_then_default() {
        use std::ffi::OsString;

        assert_eq!(
            comspec_from(Some(OsString::from(r"D:\alt\cmd.exe")), None),
            PathBuf::from(r"D:\alt\cmd.exe"),
        );
        assert_eq!(
            comspec_from(None, Some(OsString::from(r"C:\WinNT"))),
            PathBuf::from(r"C:\WinNT\System32\cmd.exe"),
        );
        assert_eq!(
            comspec_from(None, None),
            PathBuf::from(r"C:\Windows\System32\cmd.exe"),
        );
    }

    #[test]
    fn non_windows_prepare_is_identity() {
        // On the CI host (non-Windows) even a `.cmd` path passes through
        // unchanged, because the batch-shim problem is Windows-only.
        #[cfg(not(windows))]
        {
            let invocation = prepare_invocation(
                PathBuf::from("/usr/local/bin/claude"),
                vec!["--version".to_string()],
            )
            .expect("identity");
            assert_eq!(invocation.program, PathBuf::from("/usr/local/bin/claude"));
            assert_eq!(invocation.args, vec!["--version".to_string()]);
        }
    }
}
