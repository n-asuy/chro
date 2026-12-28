//! Direct OpenSSH transport. Only fixed commands enter a shell. All turn
//! data, including the working directory and prompt, travels on stdin.

use std::{
    collections::HashSet,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{bail, ensure, Context, Result};
use futures::{stream::BoxStream, StreamExt};
use serde_json::{json, Value};
use server_contract::{
    RemoteHostProbe, RemoteHostProtocol, RemoteHostStatus, SshAgent, SshEnvironment,
    SshHostCandidate, SshOptions,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    time::timeout,
};
use uuid::Uuid;

use super::{
    hermes_api::{ApiError, StartRun, StreamEvent},
    RemoteHostRecord,
};

const TIMEOUT: Duration = Duration::from_secs(18);

fn literal(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

#[derive(Clone, Debug)]
struct Destination {
    host: String,
    user: Option<String>,
    port: Option<u16>,
}

impl Destination {
    fn parse(value: &str) -> Result<Self> {
        let Some(authority) = value.strip_prefix("ssh://") else {
            ensure!(
                literal(value),
                "Expected an SSH alias or ssh://[user@]host[:port]"
            );
            return Ok(Self {
                host: value.into(),
                user: None,
                port: None,
            });
        };
        let (user, address) = match authority.split_once('@') {
            Some((user, address)) => {
                ensure!(literal(user), "Invalid SSH user");
                (Some(user.to_owned()), address)
            }
            None => (None, authority),
        };
        let (host, suffix) = if let Some(v6) = address.strip_prefix('[') {
            let (ip, rest) = v6.split_once(']').context("Invalid IPv6 address")?;
            ip.parse::<std::net::Ipv6Addr>()?;
            (ip, rest)
        } else {
            let (name, rest) = address.split_at(address.find(':').unwrap_or(address.len()));
            ensure!(literal(name), "Invalid SSH host");
            (name, rest)
        };
        let port = if suffix.is_empty() {
            None
        } else {
            Some(
                suffix
                    .strip_prefix(':')
                    .and_then(|s| s.parse::<u16>().ok())
                    .filter(|&v| v > 0)
                    .context("Invalid SSH port")?,
            )
        };
        Ok(Self {
            host: host.into(),
            user,
            port,
        })
    }
}

/// Never evaluate Match exec, ProxyCommand or any other config directive.
/// OpenSSH itself resolves the alias when the user chooses to connect.
pub fn candidates(registered: &[RemoteHostRecord]) -> Result<Vec<SshHostCandidate>> {
    let config = dirs::home_dir()
        .context("No home directory")?
        .join(".ssh/config");
    let text = match config.canonicalize() {
        Ok(path) => {
            let base = config.parent().unwrap().canonicalize()?;
            let mut text = String::new();
            collect_hosts(&base, &path, &mut HashSet::new(), &mut text)?;
            text
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let existing = registered
        .iter()
        .filter(|h| h.protocol == RemoteHostProtocol::Ssh)
        .filter_map(|h| {
            Destination::parse(&h.base_url)
                .ok()
                .map(|d| d.host.to_ascii_lowercase())
        })
        .collect();
    Ok(aliases(&text, existing))
}

fn directives(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines().filter_map(|line| {
        let line = line.split('#').next()?.trim();
        let (key, rest) = line.split_once([' ', '\t', '='])?;
        let rest = rest.trim_start();
        Some((key, rest.strip_prefix('=').unwrap_or(rest)))
    })
}

// Read ordinary config fragments under ~/.ssh, including config.d/*.conf.
// Bound recursion and decline external paths, special files and Match includes.
fn collect_hosts(
    base: &Path,
    path: &Path,
    visited: &mut HashSet<PathBuf>,
    out: &mut String,
) -> Result<()> {
    if visited.len() >= 64 || !visited.insert(path.to_owned()) || !path.is_file() {
        return Ok(());
    }
    let mut conditional = false;
    for (key, rest) in directives(&std::fs::read_to_string(path)?) {
        if key.eq_ignore_ascii_case("host") {
            conditional = false;
            out.push_str("Host ");
            out.push_str(rest);
            out.push('\n');
        } else if key.eq_ignore_ascii_case("match") {
            conditional = true;
        } else if !conditional && key.eq_ignore_ascii_case("include") {
            for pattern in rest.split_ascii_whitespace() {
                let pattern = pattern.trim_matches('"');
                let glob = base.join(pattern.strip_prefix("~/.ssh/").unwrap_or(pattern));
                let Some(dir) = glob
                    .parent()
                    .and_then(|p| p.canonicalize().ok())
                    .filter(|p| p.starts_with(base))
                else {
                    continue;
                };
                let Some(name) = glob.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                let pattern = regex::escape(name).replace(r"\*", ".*").replace(r"\?", ".");
                let regex = regex::Regex::new(&format!("^{pattern}$"))?;
                let mut files = std::fs::read_dir(dir)?
                    .flatten()
                    .filter(|entry| regex.is_match(&entry.file_name().to_string_lossy()))
                    .filter_map(|entry| entry.path().canonicalize().ok())
                    .filter(|p| p.starts_with(base))
                    .collect::<Vec<_>>();
                files.sort();
                for file in files {
                    collect_hosts(base, &file, visited, out)?;
                }
            }
        }
    }
    Ok(())
}

fn aliases(text: &str, mut seen: HashSet<String>) -> Vec<SshHostCandidate> {
    let mut result = Vec::new();
    for (key, rest) in directives(text) {
        if !key.eq_ignore_ascii_case("host") {
            continue;
        }
        for word in rest.split_ascii_whitespace() {
            let alias = word
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(word);
            if literal(alias) && seen.insert(alias.to_ascii_lowercase()) {
                result.push(SshHostCandidate {
                    alias: alias.into(),
                });
            }
        }
    }
    result
}

#[derive(Clone, Debug)]
pub struct Ssh {
    destination: Destination,
    options: SshOptions,
    sessions: PathBuf,
    program: PathBuf,
}

// Non-interactive shells often omit Homebrew and per-user Node installations.
const PATH_SETUP: &str = r#"
export PATH="$PATH:$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:$HOME/.bun/bin"
if ! command -v codex >/dev/null; then
    for bin in "$HOME"/.nvm/versions/node/*/bin; do
        if [ -x "$bin/codex" ]; then PATH="$bin:$PATH"; fi
    done
fi
"#;

const PROBE: &str = r#"
IFS= read -r dir || exit 1
case "$dir" in
    "~") dir=$HOME ;;
    "~/"*) dir=$HOME/${dir#??} ;;
    -*) dir=./$dir ;;
esac
CDPATH='' cd "$dir" || exit 1
printf 'chro-probe %s %s' "$(uname -s)" "$(uname -m)"
for tool in git claude codex python3; do
    if command -v "$tool" >/dev/null; then printf ' %s' "$tool"; fi
done
echo
"#;

fn shell_literal(script: &str) -> String {
    format!("'{}'", script.replace('\'', "'\\''"))
}

impl Ssh {
    pub(super) fn new(address: &str, options: SshOptions, sessions: PathBuf) -> Result<Self> {
        let destination = Destination::parse(address)?;
        for path in [&options.identity_file, &options.remote_dir]
            .into_iter()
            .flatten()
        {
            ensure!(
                !path.is_empty() && !path.contains(char::is_control),
                "Invalid SSH path"
            );
        }
        Ok(Self {
            destination,
            options,
            sessions,
            program: "ssh".into(),
        })
    }

    fn command(&self, script: &str) -> Command {
        let mut cmd = process::tokio_command(&self.program);
        cmd.kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .args([
                "-T",
                "-oBatchMode=yes",
                "-oConnectTimeout=8",
                "-oStrictHostKeyChecking=yes",
                "-oClearAllForwardings=yes",
                "-oForwardAgent=no",
                "-oServerAliveInterval=5",
                "-oServerAliveCountMax=3",
                "-oPermitLocalCommand=no",
                "-oRemoteCommand=none",
            ]);
        if let Some(path) = &self.options.identity_file {
            cmd.arg("-i").arg(path);
        }
        if let Some(user) = &self.destination.user {
            cmd.arg("-l").arg(user);
        }
        if let Some(port) = self.destination.port {
            cmd.arg("-p").arg(port.to_string());
        }
        cmd.arg("--").arg(&self.destination.host).arg(format!(
            "sh -c {}",
            shell_literal(&format!("{PATH_SETUP}\n{script}"))
        ));
        cmd
    }

    async fn probe_inner(&self) -> Result<RemoteHostProbe> {
        let mut child = self.command(PROBE).spawn()?;
        let dir = self.options.remote_dir.as_deref().unwrap_or("~");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!("{dir}\n").as_bytes())
            .await?;
        let output = child.wait_with_output().await?;
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr);
            if error.contains("Permission denied") || error.contains("Host key verification failed")
            {
                return Ok(RemoteHostProbe {
                    status: RemoteHostStatus::NeedsAuth,
                    environment: None,
                });
            }
            bail!("SSH probe failed");
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout
            .lines()
            .find_map(|l| l.strip_prefix("chro-probe "))
            .context("No SSH probe response")?;
        let mut parts = line.split_ascii_whitespace();
        let os = parts.next().context("Missing OS")?.into();
        let arch = parts.next().context("Missing architecture")?.into();
        let tools: Vec<_> = parts.collect();
        Ok(RemoteHostProbe {
            status: RemoteHostStatus::Connected,
            environment: Some(SshEnvironment {
                os,
                arch,
                git: tools.contains(&"git"),
                claude: tools.contains(&"claude"),
                codex: tools.contains(&"codex"),
                python3: tools.contains(&"python3"),
            }),
        })
    }

    pub async fn probe(&self) -> RemoteHostProbe {
        timeout(TIMEOUT, self.probe_inner())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(RemoteHostProbe {
                status: RemoteHostStatus::Offline,
                environment: None,
            })
    }

    async fn request(&self, request: Value) -> Result<Child> {
        let mut child = self
            .command(&format!("exec python3 -I -u -c {}", shell_literal(RUNNER)))
            .spawn()?;
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(format!("{request}\n").as_bytes())
            .await?;
        Ok(child)
    }

    async fn control(&self, request: Value) -> Result<()> {
        let output = self.request(request).await?.wait_with_output().await?;
        ensure!(
            output.status.success() && output.stdout.ends_with(b"ok\n"),
            "SSH control failed. Check Python 3, the agent CLI and the remote directory"
        );
        Ok(())
    }

    fn session_file(&self, task: Uuid) -> PathBuf {
        self.sessions
            .join(format!("{task}-{:?}", self.options.agent))
    }

    async fn start(&self, run: &StartRun, id: &str) -> Result<String> {
        let task = run.session_id.parse::<Uuid>()?;
        let id = id.parse::<Uuid>()?;
        let session = self.session_file(task);
        let resume = match std::fs::read_to_string(session) {
            Ok(text) => Some(text.parse::<Uuid>()?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let mut argv = match self.options.agent {
            SshAgent::Codex => vec!["codex", "exec", "--json", "--skip-git-repo-check"],
            SshAgent::Claude => vec![
                "claude",
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
            ],
        }
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
        if let Some(resume) = resume {
            match self.options.agent {
                SshAgent::Codex => argv.insert(2, "resume".into()),
                SshAgent::Claude => argv.push("--resume".into()),
            }
            argv.push(resume.to_string());
        }
        if self.options.agent == SshAgent::Codex {
            argv.push("-".into());
        }
        self.control(json!({"op":"start","id":id,"argv":argv,"cwd":self.options.remote_dir,"prompt":run.input})).await?;
        Ok(format!("{task}/{id}"))
    }

    pub(super) async fn start_run(&self, run: &StartRun, id: &str) -> Result<String, ApiError> {
        timeout(TIMEOUT, self.start(run, id))
            .await
            .map_err(|_| invalid("SSH start timed out"))?
            .map_err(invalid)
    }

    pub(super) async fn stop(&self, run: &str) -> Result<(), ApiError> {
        let (_, id) = ids(run)?;
        timeout(TIMEOUT, self.control(json!({"op":"stop","id":id})))
            .await
            .map_err(|_| invalid("SSH stop timed out"))?
            .map_err(invalid)
    }

    pub(super) async fn events(
        &self,
        run: &str,
        after: Option<&str>,
    ) -> Result<BoxStream<'static, Result<StreamEvent, ApiError>>, ApiError> {
        let (task, id) = ids(run)?;
        let offset = after.unwrap_or("0").parse::<u64>().map_err(invalid)?;
        let mut child = timeout(
            TIMEOUT,
            self.request(json!({"op":"read","id":id,"offset":offset})),
        )
        .await
        .map_err(|_| offline())?
        .map_err(|_| offline())?;
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        // Some login shells print a banner before executing the command.
        timeout(TIMEOUT, async {
            while let Some(line) = lines.next_line().await.map_err(|_| offline())? {
                match line.as_str() {
                    "ready" => return Ok(()),
                    "expired" => return Err(invalid("SSH turn expired before reconnect")),
                    _ => continue,
                }
            }
            Err(offline())
        })
        .await
        .map_err(|_| offline())??;
        let session = self.session_file(task);
        let state = (child, lines, session);
        let stream = futures::stream::unfold(state, |(mut child, mut lines, session)| async move {
            loop {
                let line = timeout(TIMEOUT, lines.next_line()).await.ok()?.ok()??;
                if line == "ping" {
                    child.stdin.as_mut()?.write_all(b".\n").await.ok()?;
                    continue;
                }
                let (offset, body) = line.split_once('\t')?;
                let value: Value = serde_json::from_str(body).ok()?;
                let data = if offset == "end" {
                    let _ = child.stdin.as_mut()?.write_all(b"done\n").await;
                    let _ = timeout(Duration::from_secs(2), child.wait()).await;
                    value
                } else {
                    match translate(&value, &session) {
                        Ok(Some(event)) => event,
                        Ok(None) => continue,
                        Err(_) => {
                            let _ = child.stdin.as_mut()?.write_all(b"stop\n").await;
                            let _ = timeout(Duration::from_secs(6), child.wait()).await;
                            json!({"event":"run.failed","error":"Could not save the SSH session id"})
                        }
                    }
                };
                let event = StreamEvent {
                    id: Some(offset.to_owned()),
                    data: data.to_string(),
                };
                return Some((Ok(event), (child, lines, session)));
            }
        });
        Ok(stream.boxed())
    }
}

fn invalid(error: impl std::fmt::Display) -> ApiError {
    ApiError::Status(reqwest::StatusCode::BAD_REQUEST, error.to_string())
}

fn offline() -> ApiError {
    ApiError::Unreachable("SSH stream disconnected".into())
}

fn ids(run: &str) -> Result<(Uuid, Uuid), ApiError> {
    let (task, id) = run
        .split_once('/')
        .ok_or_else(|| invalid("Invalid SSH run"))?;
    Ok((task.parse().map_err(invalid)?, id.parse().map_err(invalid)?))
}

fn translate(value: &Value, session: &Path) -> Result<Option<Value>> {
    let kind = value["type"].as_str().unwrap_or_default();
    let item = &value["item"];
    let event = match kind {
        "thread.started" | "system" => {
            if let Some(id) = value["thread_id"].as_str().or(value["session_id"].as_str()) {
                let id = id.parse::<Uuid>()?;
                let parent = session.parent().context("Missing session directory")?;
                std::fs::create_dir_all(parent)?;
                let mut file = tempfile::NamedTempFile::new_in(parent)?;
                write!(file, "{id}")?;
                file.as_file().sync_all()?;
                file.persist(session)?;
            }
            return Ok(None);
        }
        "item.completed" if item["type"] == "agent_message" => {
            // The live normalizer reads the event. Markdown transcript export
            // reads complete assistant messages from the same JSON lines.
            json!({"event":"message.delta","delta":item["text"],"type":"assistant",
                "message":{"role":"assistant","content":[{"type":"text","text":item["text"]}]}})
        }
        "item.completed" if item["type"] == "error" => return Ok(None),
        "item.started" => {
            json!({"event":"tool.started","tool":item["type"],"preview":item["command"]})
        }
        "item.completed" if item["type"] == "reasoning" => {
            json!({"event":"reasoning.available","text":item["text"]})
        }
        "item.completed" => {
            json!({"event":"tool.completed","tool":item["type"],"error":item["status"]=="failed"})
        }
        "stream_event" if value["event"]["delta"]["text"].is_string() => {
            json!({"event":"message.delta","delta":value["event"]["delta"]["text"]})
        }
        "assistant" => {
            let Some(tool) = value["message"]["content"]
                .as_array()
                .and_then(|parts| parts.iter().find(|p| p["type"] == "tool_use"))
            else {
                // Partial Claude text was already streamed. Retain the complete
                // message for transcript export, with no second live delta.
                return Ok(Some(json!({"type":"assistant","message":value["message"]})));
            };
            json!({"event":"tool.started","tool":tool["name"]})
        }
        "user" if value["message"]["content"][0]["type"] == "tool_result" => {
            json!({"event":"tool.completed","error":value["message"]["content"][0]["is_error"]==true})
        }
        _ => return Ok(None),
    };
    Ok(Some(event))
}

// A private, short-lived spool lets another ssh process attach at the last
// delivered byte offset without ever starting a second CLI. The supervisor
// owns the process group and expires if no reader renews its lease.
const RUNNER: &str = r#"
import json, os, pathlib, select, shutil, signal, subprocess, sys, time, uuid
q = json.loads(sys.stdin.readline())
root = pathlib.Path('/tmp/chro-ssh-' + str(uuid.UUID(q['id'])))
log, stop, lease, done, ack = [root / n for n in ('log','stop','lease','done','ack')]

def terminate(proc):
    for sig in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.killpg(proc.pid, sig)
        except ProcessLookupError:
            break
        if sig == signal.SIGTERM:
            time.sleep(.3)
            proc.poll()
    proc.wait()

def supervise():
    deadline = time.monotonic() + 20
    while not lease.exists():
        if stop.exists() or time.monotonic() > deadline:
            return
        time.sleep(.05)
    with log.open('wb') as output:
        proc = subprocess.Popen(q['argv'], cwd=cwd, stdin=subprocess.PIPE,
            stdout=output, stderr=subprocess.DEVNULL, start_new_session=True)
        try:
            while not stop.exists() and time.time() - lease.stat().st_mtime < 60:
                try:
                    proc.communicate(q.pop('prompt', '').encode() or None, timeout=.15)
                    break
                except subprocess.TimeoutExpired:
                    pass
        finally:
            terminate(proc)
    if stop.exists():
        return
    result = root / 'exit'
    result.write_text(str(proc.returncode))
    result.rename(done)
    deadline = time.monotonic() + 60
    while not ack.exists() and not stop.exists() and time.monotonic() < deadline:
        time.sleep(.05)

def follow():
    print('ready')
    lease.touch()
    last = time.monotonic()
    while not log.exists():
        if not root.exists(): return
        time.sleep(.05)
    terminal = None
    with log.open('rb') as stream:
        stream.seek(q['offset'])
        while root.exists():
            if time.monotonic() - last > 4:
                print('ping')
                if not select.select([sys.stdin], [], [], 12)[0]: return
                command = sys.stdin.readline().strip()
                if command == 'stop': stop.touch()
                if command != '.': return
                lease.touch()
                last = time.monotonic()
            finished = done.exists()
            offset = stream.tell()
            line = stream.readline()
            if line and (line.endswith(b'\n') or finished):
                try:
                    event = json.loads(line)
                except ValueError:
                    continue
                if not isinstance(event, dict): continue
                kind = event.get('type')
                if kind == 'turn.completed':
                    terminal = dict(event='run.completed')
                elif kind == 'result':
                    if event.get('is_error'):
                        terminal = dict(event='run.failed', error=event.get('result') or 'Claude failed')
                    else:
                        terminal = dict(event='run.completed', output=event.get('result'))
                elif kind == 'turn.failed':
                    terminal = dict(event='run.failed', error=(event.get('error') or {}).get('message') or 'Codex failed')
                else:
                    print(str(stream.tell())+'\t'+json.dumps(event))
                continue
            stream.seek(offset)
            if finished:
                code = done.read_text()
                if not terminal or (code != '0' and terminal['event'] != 'run.failed'):
                    terminal = dict(event='run.failed', error='Agent exited without success (status '+code+')')
                print('end\t'+json.dumps(terminal))
                if select.select([sys.stdin], [], [], 5)[0] and sys.stdin.readline().strip() == 'done':
                    ack.touch()
                return
            time.sleep(.06)

if q['op'] == 'start':
    cwd = os.path.expanduser(q['cwd'] or '~')
    if not os.path.isdir(cwd) or not shutil.which(q['argv'][0]):
        sys.exit(1)
    root.mkdir(mode=0o700)
    signal.signal(signal.SIGHUP, signal.SIG_IGN)
    if os.fork() == 0:
        os.setsid()
        signal.signal(signal.SIGHUP, signal.SIG_DFL)
        null = os.open(os.devnull,os.O_RDWR)
        for fd in (0,1,2): os.dup2(null,fd)
        try:
            supervise()
        finally:
            shutil.rmtree(root,ignore_errors=True)
        os._exit(0)
    print('ok')
elif root.is_symlink() or not root.is_dir() or root.stat().st_uid != os.getuid():
    print('expired')
elif q['op'] == 'read':
    follow()
elif q['op'] == 'stop':
    stop.touch()
    while root.exists(): time.sleep(.05)
    print('ok')
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concrete_unregistered_aliases_only() {
        let candidates = aliases(
            r#"
            Host * !bad ?.local user* [abc] lab LAB # contractor
            Match exec "touch unsafe"
              HostName secret.example
            hoST = "work" registered other-box
            Host -oProxyCommand=boom proxy;date `command` $(command)
            "#,
            HashSet::from(["registered".into()]),
        );
        assert_eq!(
            candidates
                .iter()
                .map(|h| h.alias.as_str())
                .collect::<Vec<_>>(),
            ["lab", "work", "other-box"]
        );
    }

    #[test]
    fn config_includes_are_local_bounded_and_cycle_safe() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let config = base.join("config");
        std::fs::write(
            &config,
            "Include ~/.ssh/*.conf\nMatch all\nInclude excluded",
        )
        .unwrap();
        std::fs::write(base.join("test.conf"), "Include config\nHost lab *").unwrap();
        std::fs::write(base.join("excluded"), "Host hidden").unwrap();
        let mut text = String::new();
        collect_hosts(&base, &config, &mut HashSet::new(), &mut text).unwrap();
        assert_eq!(text, "Host lab *\n");
    }

    #[test]
    fn old_registry_omits_protocol_and_ssh_fields() {
        let registry: super::super::RegistryFile = serde_json::from_value(json!({"hosts":[{
            "id":Uuid::nil(),"name":"old","base_url":"http://old","enabled":true
        }]}))
        .unwrap();
        assert_eq!(registry.hosts[0].protocol, RemoteHostProtocol::HermesApi);
        assert!(registry.hosts[0].ssh.is_none());
    }

    #[test]
    fn destinations_are_data_and_never_ssh_options() {
        for bad in [
            "",
            "-oProxyCommand=foo",
            "alice@host",
            "ssh://-bad",
            "ssh://-l@box",
            "ssh://a:b@host",
            "ssh://host:0",
            "ssh://host:65536",
            "ssh://host/path",
            "ssh://x@y@z",
            "ssh://box?option",
            "box;id",
            "foo\nbar",
            "foo $(echo)",
            "ssh://[::1]oops",
        ] {
            assert!(Destination::parse(bad).is_err(), "{bad}");
        }
        let ssh = Ssh::new(
            "ssh://user@[::1]:2222",
            SshOptions {
                identity_file: Some("/keys/space ; $file".into()),
                ..Default::default()
            },
            PathBuf::new(),
        )
        .unwrap();
        let cmd = ssh.command(PROBE);
        let args: Vec<_> = cmd
            .as_std()
            .get_args()
            .map(|s| s.to_str().unwrap())
            .collect();
        assert!(args.contains(&"-oBatchMode=yes"));
        assert!(args.contains(&"-oStrictHostKeyChecking=yes"));
        assert_eq!(
            &args[args.len() - 9..args.len() - 1],
            [
                "-i",
                "/keys/space ; $file",
                "-l",
                "user",
                "-p",
                "2222",
                "--",
                "::1"
            ]
        );
    }

    #[cfg(unix)]
    fn fixture(script: &str) -> (tempfile::TempDir, Ssh) {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let cwd = dir.join("space ' ; $(touch injected)");
        std::fs::create_dir(&cwd).unwrap();
        let write = |name: &str, body: &str| {
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        };
        write(
            "ssh",
            r#"
            export PATH="$(dirname "$0"):$PATH"
            for cmd do :; done
            exec /bin/sh -c "$cmd"
        "#,
        );
        write("codex", script);
        write("claude", script);
        let mut ssh = Ssh::new(
            "test",
            SshOptions {
                remote_dir: Some(cwd.display().to_string()),
                ..Default::default()
            },
            dir.join("sessions"),
        )
        .unwrap();
        ssh.program = dir.join("ssh");
        (temp, ssh)
    }

    #[cfg(unix)]
    async fn run(ssh: &Ssh, task: Uuid) -> String {
        ssh.start_run(
            &StartRun {
                input: "--help; $(touch injected)\n'quoted'".into(),
                session_id: task.to_string(),
            },
            &Uuid::new_v4().to_string(),
        )
        .await
        .unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fake_ssh_probes_streams_reconnects_and_resumes() {
        let (_temp, ssh) = fixture(
            r#"
            set -eu
            cat > input
            printf '%s\n' "$@" >> argv
            echo '{"type":"thread.started","thread_id":"00000000-0000-0000-0000-000000000123"}'
            echo '{"type":"item.completed","item":{"type":"agent_message","text":"first"}}'
            while [ ! -f proceed ]; do sleep .05; done
            echo '{"type":"item.completed","item":{"type":"agent_message","text":"second"}}'
            echo '{"type":"turn.completed"}'
        "#,
        );
        let probe = ssh.probe().await;
        assert_eq!(probe.status, RemoteHostStatus::Connected);
        assert!(probe.environment.unwrap().codex);
        let task = Uuid::new_v4();
        let cwd = Path::new(ssh.options.remote_dir.as_ref().unwrap());
        let id = run(&ssh, task).await;
        let mut stream = ssh.events(&id, None).await.unwrap();
        let first = stream.next().await.unwrap().unwrap();
        assert!(first.data.contains("first"));
        drop(stream);
        assert_eq!(
            std::fs::read_to_string(cwd.join("input")).unwrap(),
            "--help; $(touch injected)\n'quoted'"
        );
        assert!(!cwd.join("injected").exists());
        std::fs::write(cwd.join("proceed"), "").unwrap();
        let mut stream = ssh.events(&id, first.id.as_deref()).await.unwrap();
        assert!(stream
            .next()
            .await
            .unwrap()
            .unwrap()
            .data
            .contains("second"));
        assert!(stream
            .next()
            .await
            .unwrap()
            .unwrap()
            .data
            .contains("run.completed"));
        let next = run(&ssh, task).await;
        let mut stream = ssh.events(&next, None).await.unwrap();
        assert!(stream.next().await.unwrap().unwrap().data.contains("first"));
        let argv = std::fs::read_to_string(cwd.join("argv")).unwrap();
        assert_eq!(argv.matches("exec\n").count(), 2);
        assert!(argv.contains(
            "resume\n--json\n--skip-git-repo-check\n00000000-0000-0000-0000-000000000123\n-"
        ));
        assert!(stream
            .next()
            .await
            .unwrap()
            .unwrap()
            .data
            .contains("second"));
        assert!(stream
            .next()
            .await
            .unwrap()
            .unwrap()
            .data
            .contains("run.completed"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_deltas_and_completions_replay_as_one_reply() {
        use executors::executors::hermes_api::{replay_log_entries, RunEvent};
        use log_types::LogEntry;
        let (_temp, mut ssh) = fixture(
            r#"
            test "$1" = "-p" || exit 1
            cat >/dev/null
            echo '{"type":"system","session_id":"00000000-0000-0000-0000-000000000123"}'
            echo '{"type":"stream_event","event":{"delta":{"text":"hello"}}}'
            echo '{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"hello"}]}}'
            echo '{"type":"result","result":"hello","is_error":false}'
        "#,
        );
        ssh.options.agent = SshAgent::Claude;
        let task = Uuid::new_v4();
        let id = run(&ssh, task).await;
        let mut stream = ssh.events(&id, None).await.unwrap();
        let mut log = Vec::new();
        while let Some(event) = stream.next().await {
            let data = event.unwrap().data;
            let end = matches!(RunEvent::parse(&data), Some(RunEvent::RunCompleted { .. }));
            log.push(LogEntry::Stdout(data));
            if end {
                break;
            }
        }
        assert_eq!(log.len(), 3);
        assert_eq!(
            replay_log_entries(&log)
                .iter()
                .filter(|e| matches!(e, LogEntry::JsonPatch(_)))
                .count(),
            1
        );
        assert!(ssh.session_file(task).exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fake_ssh_cancellation_kills_even_term_ignoring_children() {
        let (_temp, ssh) = fixture(
            r#"
            trap '' TERM
            sleep 60 &
            echo "$$ $!" > pids
            echo '{"type":"item.completed","item":{"type":"agent_message","text":"running"}}'
            wait
        "#,
        );
        let id = run(&ssh, Uuid::new_v4()).await;
        let mut stream = ssh.events(&id, None).await.unwrap();
        assert!(stream
            .next()
            .await
            .unwrap()
            .unwrap()
            .data
            .contains("running"));
        ssh.stop(&id).await.unwrap();
        let cwd = Path::new(ssh.options.remote_dir.as_ref().unwrap());
        for pid in std::fs::read_to_string(cwd.join("pids"))
            .unwrap()
            .split_whitespace()
        {
            let pid = nix::unistd::Pid::from_raw(pid.parse().unwrap());
            assert_eq!(
                nix::sys::signal::kill(pid, None),
                Err(nix::errno::Errno::ESRCH)
            );
        }
    }
}
