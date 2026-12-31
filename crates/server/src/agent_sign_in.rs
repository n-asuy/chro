//! Signing the agent CLIs in on a cloud machine, from another computer.
//!
//! Each CLI keeps its own sign-in. On a cloud machine nobody sits at a
//! terminal, so this runs the CLI's own login command, shows its prompt (a
//! link, and for some CLIs a one-time code) to the person through the desktop,
//! and for a CLI that asks for a code back passes the pasted code to it. The
//! CLI completes the sign-in with its vendor and stores the result itself, in
//! the login directory the machine shares across its owner's sessions. The
//! server never reads or holds the resulting credential.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::ChildStdin;
use tokio_util::sync::CancellationToken;

/// The variable a cloud machine sets when its agent logins are shared and may
/// be signed in from the desktop. On a person's own computer the CLIs are
/// signed in by the person in their own terminal, so the routes stay off.
pub(crate) const ENABLE_VAR: &str = "CHRO_AGENT_SIGN_IN";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Agent {
    Claude,
    Codex,
}

impl Agent {
    pub(crate) const ALL: [Agent; 2] = [Agent::Claude, Agent::Codex];

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            _ => None,
        }
    }

    fn login_args(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["auth", "login", "--claudeai"],
            Self::Codex => &["login", "--device-auth"],
        }
    }

    fn status_args(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["auth", "status", "--json"],
            Self::Codex => &["login", "status"],
        }
    }

    /// How long the CLI itself keeps its prompt valid.
    fn timeout(self) -> Duration {
        match self {
            Self::Claude => Duration::from_secs(600),
            Self::Codex => Duration::from_secs(900),
        }
    }

    fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    /// The login command is running and has not shown its prompt yet.
    Starting,
    /// The prompt is out; the person is signing in in their browser.
    Waiting,
    /// The pasted code was handed to the CLI, which is finishing the sign-in.
    Verifying,
    SignedIn,
    Failed,
    Cancelled,
}

impl Phase {
    fn active(self) -> bool {
        matches!(self, Self::Starting | Self::Waiting | Self::Verifying)
    }
}

/// What the person needs to finish the sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Prompt {
    /// The vendor's own sign-in page.
    pub(crate) url: String,
    /// A code to enter on that page (device sign-in).
    pub(crate) user_code: Option<String>,
    /// Whether the page hands back a code to paste here.
    pub(crate) needs_code: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Flow {
    pub(crate) phase: Phase,
    pub(crate) prompt: Option<Prompt>,
    pub(crate) error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct AgentStatus {
    pub(crate) agent: Agent,
    pub(crate) signed_in: bool,
    pub(crate) flow: Option<Flow>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum SignInError {
    #[error("Agent sign-in is available only on a cloud machine")]
    Disabled,
    #[error("No {0} sign-in is waiting for a code")]
    NotWaitingForCode(&'static str),
    #[error("That does not look like a sign-in code")]
    InvalidCode,
    #[error("Could not start the {0} sign-in: {1}")]
    Spawn(&'static str, String),
}

struct Running {
    flow: Flow,
    cancel: CancellationToken,
    stdin: Option<ChildStdin>,
    code_sent: bool,
}

/// The sign-ins of one machine, one at a time per CLI.
pub(crate) struct AgentSignIns {
    enabled: bool,
    programs: HashMap<Agent, String>,
    flows: Mutex<HashMap<Agent, Arc<tokio::sync::Mutex<Running>>>>,
}

impl AgentSignIns {
    pub(crate) fn from_env() -> Self {
        let enabled = std::env::var(ENABLE_VAR).is_ok_and(|v| v == "shared");
        Self::new(
            enabled,
            HashMap::from([
                (Agent::Claude, "claude".into()),
                (Agent::Codex, "codex".into()),
            ]),
        )
    }

    pub(crate) fn new(enabled: bool, programs: HashMap<Agent, String>) -> Self {
        Self {
            enabled,
            programs,
            flows: Mutex::new(HashMap::new()),
        }
    }

    fn program(&self, agent: Agent) -> &str {
        self.programs
            .get(&agent)
            .map(String::as_str)
            .unwrap_or(match agent {
                Agent::Claude => "claude",
                Agent::Codex => "codex",
            })
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    /// Count live login terminals without launching a status command.
    pub(crate) async fn active_count(&self) -> u32 {
        let mut count = 0;
        for agent in Agent::ALL {
            if let Some(running) = self.running(agent) {
                if running.lock().await.flow.phase.active() {
                    count += 1;
                }
            }
        }
        count
    }

    fn ensure_enabled(&self) -> Result<(), SignInError> {
        if self.enabled {
            Ok(())
        } else {
            Err(SignInError::Disabled)
        }
    }

    fn running(&self, agent: Agent) -> Option<Arc<tokio::sync::Mutex<Running>>> {
        self.flows.lock().unwrap().get(&agent).cloned()
    }

    pub(crate) async fn status(&self) -> Result<Vec<AgentStatus>, SignInError> {
        self.ensure_enabled()?;
        let mut statuses = Vec::new();
        for agent in Agent::ALL {
            let flow = match self.running(agent) {
                Some(running) => Some(running.lock().await.flow.clone()),
                None => None,
            };
            let in_progress = flow.as_ref().is_some_and(|f| f.phase.active());
            // While a login runs the CLI's stored state is in flux; the flow
            // says how it is going.
            let signed_in = !in_progress && self.signed_in(agent).await;
            statuses.push(AgentStatus {
                agent,
                signed_in,
                flow,
            });
        }
        Ok(statuses)
    }

    /// Asks the CLI itself whether it is signed in.
    async fn signed_in(&self, agent: Agent) -> bool {
        let output = process::tokio_command(self.program(agent))
            .args(agent.status_args())
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(20), output).await else {
            return false;
        };
        match agent {
            Agent::Claude => serde_json::from_slice::<serde_json::Value>(&output.stdout)
                .ok()
                .and_then(|v| v["loggedIn"].as_bool())
                .unwrap_or(false),
            Agent::Codex => output.status.success(),
        }
    }

    /// Starts the CLI's login, or returns the one already in progress.
    pub(crate) async fn start(&self, agent: Agent) -> Result<Flow, SignInError> {
        self.ensure_enabled()?;
        if let Some(running) = self.running(agent) {
            let running = running.lock().await;
            if running.flow.phase.active() {
                return Ok(running.flow.clone());
            }
        }
        let mut child = process::tokio_command(self.program(agent))
            .args(agent.login_args())
            // Nothing is shown on this machine: the link goes to the person.
            .env("BROWSER", "true")
            .env_remove("DISPLAY")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| SignInError::Spawn(agent.display_name(), e.to_string()))?;
        let cancel = CancellationToken::new();
        let running = Arc::new(tokio::sync::Mutex::new(Running {
            flow: Flow {
                phase: Phase::Starting,
                prompt: None,
                error: None,
            },
            cancel: cancel.clone(),
            stdin: child.stdin.take(),
            code_sent: false,
        }));
        self.flows.lock().unwrap().insert(agent, running.clone());

        let output = Arc::new(Mutex::new(String::new()));
        let mut readers = Vec::new();
        for stream in [
            child
                .stdout
                .take()
                .map(|s| Box::new(s) as Box<dyn AsyncRead + Send + Unpin>),
            child
                .stderr
                .take()
                .map(|s| Box::new(s) as Box<dyn AsyncRead + Send + Unpin>),
        ]
        .into_iter()
        .flatten()
        {
            readers.push(tokio::spawn(read_prompt(
                agent,
                stream,
                output.clone(),
                running.clone(),
            )));
        }

        let flow = running.clone();
        tokio::spawn(async move {
            let ended = tokio::select! {
                status = child.wait() => Some(status),
                _ = cancel.cancelled() => None,
                _ = tokio::time::sleep(agent.timeout()) => {
                    let _ = child.kill().await;
                    let mut running = flow.lock().await;
                    running.flow.phase = Phase::Failed;
                    running.flow.error = Some(format!(
                        "The {} sign-in timed out. Start it again.",
                        agent.display_name()
                    ));
                    return;
                }
            };
            if ended.is_some() {
                // What the CLI printed last explains a failure; let it arrive.
                for reader in readers {
                    let _ = reader.await;
                }
            }
            let mut running = flow.lock().await;
            running.stdin = None;
            match ended {
                None => {
                    let _ = child.kill().await;
                    running.flow.phase = Phase::Cancelled;
                }
                Some(Ok(status)) if status.success() => running.flow.phase = Phase::SignedIn,
                Some(result) => {
                    running.flow.phase = Phase::Failed;
                    running.flow.error = Some(if running.code_sent {
                        format!(
                            "{} did not accept that code. Start the sign-in again.",
                            agent.display_name()
                        )
                    } else {
                        let detail = match result {
                            Ok(status) => last_line(&output.lock().unwrap())
                                .unwrap_or_else(|| status.to_string()),
                            Err(error) => error.to_string(),
                        };
                        format!("The {} sign-in failed: {detail}", agent.display_name())
                    });
                }
            }
        });
        let flow = running.lock().await.flow.clone();
        Ok(flow)
    }

    /// Hands the code the sign-in page showed back to the waiting CLI.
    pub(crate) async fn submit_code(&self, agent: Agent, code: &str) -> Result<Flow, SignInError> {
        self.ensure_enabled()?;
        let code = code.trim();
        if code.is_empty()
            || code.len() > 512
            || !code
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '#' | '-' | '_' | '.'))
        {
            return Err(SignInError::InvalidCode);
        }
        let running = self
            .running(agent)
            .ok_or(SignInError::NotWaitingForCode(agent.display_name()))?;
        let mut running = running.lock().await;
        let waiting = running.flow.phase == Phase::Waiting
            && running.flow.prompt.as_ref().is_some_and(|p| p.needs_code)
            && !running.code_sent;
        let stdin = running.stdin.as_mut().filter(|_| waiting);
        let Some(stdin) = stdin else {
            return Err(SignInError::NotWaitingForCode(agent.display_name()));
        };
        let line = format!("{code}\n");
        if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
            return Err(SignInError::NotWaitingForCode(agent.display_name()));
        }
        running.code_sent = true;
        running.flow.phase = Phase::Verifying;
        Ok(running.flow.clone())
    }

    pub(crate) async fn cancel(&self, agent: Agent) -> Result<(), SignInError> {
        self.ensure_enabled()?;
        if let Some(running) = self.running(agent) {
            running.lock().await.cancel.cancel();
        }
        Ok(())
    }
}

/// Collects one of the CLI's output streams and publishes its prompt once the
/// whole of it has arrived.
async fn read_prompt(
    agent: Agent,
    mut stream: Box<dyn AsyncRead + Send + Unpin>,
    output: Arc<Mutex<String>>,
    running: Arc<tokio::sync::Mutex<Running>>,
) {
    let mut buffer = [0u8; 4096];
    loop {
        let read = match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(read) => read,
        };
        let prompt = {
            let mut text = output.lock().unwrap();
            text.push_str(&String::from_utf8_lossy(&buffer[..read]));
            if text.len() > 16_384 {
                let cut = text.len() - 16_384;
                let cut = (cut..text.len())
                    .find(|i| text.is_char_boundary(*i))
                    .unwrap_or(text.len());
                text.drain(..cut);
            }
            parse_prompt(agent, &text)
        };
        if let Some(prompt) = prompt {
            let mut running = running.lock().await;
            if running.flow.phase == Phase::Starting {
                running.flow.prompt = Some(prompt);
                running.flow.phase = Phase::Waiting;
            }
        }
    }
}

/// The prompt in what the CLI printed so far, once it is complete.
pub(crate) fn parse_prompt(agent: Agent, output: &str) -> Option<Prompt> {
    let plain = strip_ansi(output);
    match agent {
        Agent::Claude => complete_links(&plain)
            .find(|url| {
                reqwest::Url::parse(url).is_ok_and(|u| {
                    matches!(u.host_str(), Some("claude.com" | "claude.ai"))
                        && u.query_pairs().any(|(k, v)| k == "code" && v == "true")
                })
            })
            .map(|url| Prompt {
                url,
                user_code: None,
                needs_code: true,
            }),
        Agent::Codex => {
            let marker = plain.to_ascii_lowercase().find("one-time code")?;
            let url = complete_links(&plain[..marker]).find(|url| {
                reqwest::Url::parse(url).is_ok_and(|u| u.host_str() == Some("auth.openai.com"))
            })?;
            let after = plain[marker..].split_once('\n')?.1;
            // The code is complete once whitespace follows it.
            let (code, rest) = after.trim_start().split_once(char::is_whitespace)?;
            let _ = rest;
            is_device_code(code).then(|| Prompt {
                url,
                user_code: Some(code.to_string()),
                needs_code: false,
            })
        }
    }
}

/// Links followed by whitespace, so a link still arriving is never taken.
fn complete_links(text: &str) -> impl Iterator<Item = String> + '_ {
    text.match_indices("https://")
        .filter_map(move |(start, _)| {
            let rest = &text[start..];
            let end = rest.find(char::is_whitespace)?;
            Some(rest[..end].to_string())
        })
}

fn is_device_code(code: &str) -> bool {
    let parts: Vec<&str> = code.split('-').collect();
    parts.len() >= 2
        && parts.iter().all(|p| {
            p.len() >= 4
                && p.chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        })
}

fn strip_ansi(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        plain.push(c);
    }
    plain
}

fn last_line(output: &str) -> Option<String> {
    strip_ansi(output)
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(|line| line.chars().take(300).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE_OUTPUT: &str = "Opening browser to sign in…\nIf the browser didn't open, visit: https://claude.com/cai/oauth/authorize?code=true&client_id=abc&redirect_uri=https%3A%2F%2Fplatform.claude.com%2Foauth%2Fcode%2Fcallback&state=xyz\nPaste code here if prompted > ";
    const CODEX_OUTPUT: &str = "\nWelcome to Codex [v\u{1b}[90m0.169.0\u{1b}[0m]\nFollow these steps to sign in with ChatGPT using device code authorization:\n\n1. Open this link in your browser and sign in to your account\n   \u{1b}[94mhttps://auth.openai.com/codex/device\u{1b}[0m\n\n2. Enter this one-time code \u{1b}[90m(expires in 15 minutes)\u{1b}[0m\n   \u{1b}[94mYIXD-DD2CM\u{1b}[0m\n\n";

    #[test]
    fn claude_prompt_is_its_authorize_link_and_asks_for_a_code() {
        let prompt = parse_prompt(Agent::Claude, CLAUDE_OUTPUT).unwrap();
        assert!(prompt
            .url
            .starts_with("https://claude.com/cai/oauth/authorize?code=true"));
        assert!(prompt.url.ends_with("state=xyz"));
        assert!(prompt.needs_code);
        assert_eq!(prompt.user_code, None);
    }

    #[test]
    fn codex_prompt_is_the_device_page_and_its_one_time_code() {
        let prompt = parse_prompt(Agent::Codex, CODEX_OUTPUT).unwrap();
        assert_eq!(prompt.url, "https://auth.openai.com/codex/device");
        assert_eq!(prompt.user_code.as_deref(), Some("YIXD-DD2CM"));
        assert!(!prompt.needs_code);
    }

    #[test]
    fn a_prompt_still_arriving_is_not_published() {
        // The link has not ended yet.
        let cut = CLAUDE_OUTPUT.find("state=").unwrap();
        assert_eq!(parse_prompt(Agent::Claude, &CLAUDE_OUTPUT[..cut]), None);
        // The code has not ended yet.
        let cut = CODEX_OUTPUT.find("DD2CM").unwrap() + 3;
        assert_eq!(parse_prompt(Agent::Codex, &CODEX_OUTPUT[..cut]), None);
        // A link to somewhere else is never shown as the sign-in page.
        assert_eq!(
            parse_prompt(
                Agent::Claude,
                "visit https://evil.example/authorize?code=true now\n"
            ),
            None
        );
    }

    /// A stand-in CLI: prints a prompt, then succeeds only for the code `good`.
    fn fake_cli(dir: &std::path::Path, script: &str, windows_script: &str) -> String {
        let (name, contents) = if cfg!(windows) {
            ("cli.cmd", windows_script.replace('\n', "\r\n"))
        } else {
            ("cli", format!("#!/bin/sh\n{script}\n"))
        };
        let path = dir.join(name);
        std::fs::write(&path, contents).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path.to_string_lossy().into_owned()
    }

    fn sign_ins(program: String) -> AgentSignIns {
        AgentSignIns::new(
            true,
            HashMap::from([(Agent::Claude, program.clone()), (Agent::Codex, program)]),
        )
    }

    async fn until(sign_ins: &AgentSignIns, agent: Agent, phase: Phase) -> Flow {
        for _ in 0..100 {
            let flow = sign_ins.running(agent).unwrap().lock().await.flow.clone();
            if flow.phase == phase {
                return flow;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{agent:?} never reached {phase:?}");
    }

    const CLAUDE_CLI: &str = r#"
if [ "$1 $2" = "auth status" ]; then
  if [ -f "$(dirname "$0")/signed-in" ]; then echo '{"loggedIn":true}'; else echo '{"loggedIn":false}'; fi
  exit 0
fi
printf 'visit: https://claude.com/cai/oauth/authorize?code=true&state=s\nPaste code here if prompted > '
read code
[ "$code" = good ] || exit 1
touch "$(dirname "$0")/signed-in"
"#;

    const CLAUDE_WINDOWS_CLI: &str = r#"@echo off
if "%~1 %~2"=="auth status" goto status
echo visit: https://claude.com/cai/oauth/authorize?code=true^&state=s
set /p code=Paste code here if prompted ^>
if not "%code%"=="good" exit /b 1
type nul > "%~dp0signed-in"
exit /b 0
:status
if exist "%~dp0signed-in" (echo {"loggedIn":true}) else (echo {"loggedIn":false})
exit /b 0
"#;

    const CODEX_WINDOWS_CLI: &str = r#"@echo off
if "%~1 %~2"=="login status" exit /b 1
if "%~1"=="auth" goto status
echo 1. Open https://auth.openai.com/codex/device
echo 2. Enter this one-time code
echo    ABCD-EFGH
set /p done= > nul
exit /b 0
:status
echo {"loggedIn":false}
exit /b 0
"#;

    #[tokio::test]
    async fn a_pasted_code_reaches_the_cli_and_the_sign_in_completes() {
        let dir = tempfile::tempdir().unwrap();
        let sign_ins = sign_ins(fake_cli(dir.path(), CLAUDE_CLI, CLAUDE_WINDOWS_CLI));
        assert!(!sign_ins.status().await.unwrap()[0].signed_in);

        sign_ins.start(Agent::Claude).await.unwrap();
        let waiting = until(&sign_ins, Agent::Claude, Phase::Waiting).await;
        assert!(waiting.prompt.unwrap().needs_code);
        assert_eq!(sign_ins.active_count().await, 1);

        let verifying = sign_ins.submit_code(Agent::Claude, " good ").await.unwrap();
        assert_eq!(verifying.phase, Phase::Verifying);
        until(&sign_ins, Agent::Claude, Phase::SignedIn).await;
        assert_eq!(sign_ins.active_count().await, 0);
        assert!(sign_ins.status().await.unwrap()[0].signed_in);
    }

    #[tokio::test]
    async fn a_rejected_code_says_so_and_a_second_code_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let sign_ins = sign_ins(fake_cli(dir.path(), CLAUDE_CLI, CLAUDE_WINDOWS_CLI));
        sign_ins.start(Agent::Claude).await.unwrap();
        until(&sign_ins, Agent::Claude, Phase::Waiting).await;
        sign_ins.submit_code(Agent::Claude, "bad").await.unwrap();
        assert_eq!(
            sign_ins
                .submit_code(Agent::Claude, "good")
                .await
                .unwrap_err(),
            SignInError::NotWaitingForCode("Claude Code")
        );
        let failed = until(&sign_ins, Agent::Claude, Phase::Failed).await;
        assert!(failed.error.unwrap().contains("did not accept that code"));
        assert!(!sign_ins.status().await.unwrap()[0].signed_in);
    }

    #[tokio::test]
    async fn only_a_code_shaped_answer_is_passed_on() {
        let dir = tempfile::tempdir().unwrap();
        let sign_ins = sign_ins(fake_cli(dir.path(), CLAUDE_CLI, CLAUDE_WINDOWS_CLI));
        sign_ins.start(Agent::Claude).await.unwrap();
        until(&sign_ins, Agent::Claude, Phase::Waiting).await;
        for code in ["", "good\nrm -rf /", "a b", &"x".repeat(600)] {
            assert_eq!(
                sign_ins.submit_code(Agent::Claude, code).await.unwrap_err(),
                SignInError::InvalidCode,
                "{code:?}"
            );
        }
        // The flow is still waiting for the real code.
        assert_eq!(
            sign_ins
                .submit_code(Agent::Claude, "good")
                .await
                .unwrap()
                .phase,
            Phase::Verifying
        );
    }

    #[tokio::test]
    async fn a_device_sign_in_finishes_on_its_own_and_can_be_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_cli(
            dir.path(),
            r#"
if [ "$1 $2" = "login status" ]; then exit 1; fi
if [ "$1" = auth ]; then echo '{"loggedIn":false}'; exit 0; fi
printf '1. Open https://auth.openai.com/codex/device\n2. Enter this one-time code\n   ABCD-EFGH\n'
read done
"#,
            CODEX_WINDOWS_CLI,
        );
        let sign_ins = sign_ins(cli);
        // Starting twice is the same sign-in.
        sign_ins.start(Agent::Codex).await.unwrap();
        sign_ins.start(Agent::Codex).await.unwrap();
        let waiting = until(&sign_ins, Agent::Codex, Phase::Waiting).await;
        assert_eq!(
            waiting.prompt.unwrap().user_code.as_deref(),
            Some("ABCD-EFGH")
        );
        // A device sign-in takes no pasted code.
        assert!(sign_ins.submit_code(Agent::Codex, "good").await.is_err());

        sign_ins.cancel(Agent::Codex).await.unwrap();
        until(&sign_ins, Agent::Codex, Phase::Cancelled).await;
        let status = sign_ins.status().await.unwrap();
        assert!(!status[1].signed_in);
        assert_eq!(status[1].flow.as_ref().unwrap().phase, Phase::Cancelled);
    }

    #[tokio::test]
    async fn a_cli_that_exits_without_a_prompt_reports_why() {
        let dir = tempfile::tempdir().unwrap();
        let sign_ins = sign_ins(fake_cli(
            dir.path(),
            "echo 'Error: device code login is not enabled' >&2; exit 1",
            "@echo off\necho Error: device code login is not enabled 1>&2\nexit /b 1\n",
        ));
        sign_ins.start(Agent::Codex).await.unwrap();
        let failed = until(&sign_ins, Agent::Codex, Phase::Failed).await;
        assert!(failed
            .error
            .unwrap()
            .contains("device code login is not enabled"));
    }

    #[tokio::test]
    async fn nothing_runs_off_a_cloud_machine() {
        let sign_ins = AgentSignIns::new(false, HashMap::new());
        assert_eq!(sign_ins.status().await.unwrap_err(), SignInError::Disabled);
        assert_eq!(
            sign_ins.start(Agent::Claude).await.unwrap_err(),
            SignInError::Disabled
        );
    }
}
