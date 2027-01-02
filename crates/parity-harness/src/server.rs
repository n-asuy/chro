//! The server side of a capture: an isolated `chro-server` on a profile,
//! the HTTP calls that set scene state in it, and materializing the fixture
//! into a fresh profile through the server's own import.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use server_contract::operator::runtime_file::{self, RuntimeFile};

use crate::capture::SceneServer;
use crate::capture_spec::{Locale, Theme};
use crate::fixture::{prepare_profile, PreparedProfile, FIXTURE_FILE, REVISION_FILE};
use crate::web_suite::PollClock;

/// A `chro-server` on a profile directory, isolated from every other
/// server on the machine: its own database (`<profile>/db.sqlite`), any
/// free port, no browser, and none of the caller's `CHRO_*` variables.
pub struct IsolatedServer {
    child: Child,
    runtime: RuntimeFile,
    log: PathBuf,
}

/// The server's database inside a profile.
pub const PROFILE_DATABASE: &str = "db.sqlite";
/// The server's combined output inside a profile.
pub const SERVER_LOG: &str = "server.log";
/// The server's preferences inside a profile. A desktop data directory's
/// profile is `<data>/backend`, whose `config.json` is the one the app's
/// embedded server reads, so state set here is the state the app opens with.
pub const PROFILE_CONFIG: &str = "config.json";
/// A debug server's asset directory inside a profile.
pub const PROFILE_ASSETS: &str = "assets";

/// The environment of an isolated server: the caller's variables without
/// any `CHRO_*`, the profile's own preferences file (without it the server
/// would read and write the user's) and asset directory, and
/// `CHRO_WEB_BUNDLE` when a web bundle is served.
pub fn server_environment(
    inherited: impl IntoIterator<Item = (OsString, OsString)>,
    profile: &Path,
    bundle: Option<&Path>,
) -> Vec<(OsString, OsString)> {
    let mut environment: Vec<(OsString, OsString)> = inherited
        .into_iter()
        .filter(|(name, _)| !name.to_string_lossy().starts_with("CHRO_"))
        .collect();
    environment.push((
        OsString::from("CHRO_CONFIG_PATH"),
        profile.join(PROFILE_CONFIG).into_os_string(),
    ));
    // A debug (parity-fixture) build otherwise keeps its assets in the
    // source tree it was compiled from; release builds ignore this.
    environment.push((
        OsString::from("CHRO_ASSET_DIR"),
        profile.join(PROFILE_ASSETS).into_os_string(),
    ));
    if let Some(bundle) = bundle {
        environment.push((
            OsString::from("CHRO_WEB_BUNDLE"),
            bundle.as_os_str().to_os_string(),
        ));
    }
    environment
}

fn server_arguments(command: &mut std::process::Command, database: &Path) -> Result<()> {
    #[cfg(all(test, unix))]
    if command.get_program() == std::env::current_exe()? {
        command
            .args(["--exact", "server::tests::http_stand_in", "--nocapture"])
            .env("CHRO_TEST_DATABASE", database);
        return Ok(());
    }
    command
        .arg("--db-path")
        .arg(database)
        .args(["--port", "0", "--no-open", "--mobile-port", "0"]);
    Ok(())
}

/// How often a starting server's runtime file is looked for.
const START_POLL: Duration = Duration::from_millis(50);

impl IsolatedServer {
    pub fn start(
        binary: &Path,
        profile: &Path,
        bundle: Option<&Path>,
        clock: &mut impl PollClock,
        timeout: Duration,
    ) -> Result<Self> {
        if !profile.is_dir() {
            bail!("profile {} is not a directory", profile.display());
        }
        let database = profile.join(PROFILE_DATABASE);
        let log = profile.join(SERVER_LOG);
        let output =
            std::fs::File::create(&log).with_context(|| format!("create {}", log.display()))?;
        let errors = output
            .try_clone()
            .with_context(|| format!("share {}", log.display()))?;
        let mut command = process::std_command(binary);
        command
            .env_clear()
            .envs(server_environment(std::env::vars_os(), profile, bundle));
        server_arguments(&mut command, &database)?;
        let mut child = command
            .stdin(Stdio::null())
            .stdout(output)
            .stderr(errors)
            .spawn()
            .with_context(|| format!("start {}", binary.display()))?;
        let runtime_path = runtime_file::path_for_database(&database);
        let start = clock.now();
        loop {
            if let Some(status) = child.try_wait().context("poll the server process")? {
                let output = std::fs::read_to_string(&log).unwrap_or_default();
                bail!(
                    "{} exited with {status} before publishing {}: {}",
                    binary.display(),
                    runtime_path.display(),
                    output.trim()
                );
            }
            // A runtime file from an earlier server on this profile names
            // another pid and is ignored.
            if let Ok(runtime) = runtime_file::read(&runtime_path) {
                if runtime.pid == child.id() {
                    return Ok(Self {
                        child,
                        runtime,
                        log,
                    });
                }
            }
            if clock.now().saturating_sub(start) >= timeout {
                let _ = child.kill();
                let _ = child.wait();
                bail!(
                    "{} did not publish {} within {} ms",
                    binary.display(),
                    runtime_path.display(),
                    timeout.as_millis()
                );
            }
            clock.sleep(START_POLL);
        }
    }

    pub fn url(&self) -> &str {
        &self.runtime.url
    }

    pub fn owner_token(&self) -> &str {
        &self.runtime.owner_token
    }

    pub fn runtime(&self) -> &RuntimeFile {
        &self.runtime
    }

    pub fn log(&self) -> &Path {
        &self.log
    }

    /// Stop the server and wait for it to exit.
    pub fn stop(mut self) -> Result<()> {
        self.terminate()
    }

    fn terminate(&mut self) -> Result<()> {
        if self
            .child
            .try_wait()
            .context("poll the server process")?
            .is_some()
        {
            return Ok(());
        }
        self.child.kill().context("stop the server")?;
        self.child.wait().context("wait for the server")?;
        Ok(())
    }
}

impl Drop for IsolatedServer {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}

/// The UI state key whose `true` marks onboarding as finished.
pub const ONBOARDING_COMPLETE_KEY: &str = "chro:onboarding:v1:complete";
/// The fixture import route (`parity-fixture` server builds only).
pub const FIXTURE_IMPORT_ROUTE: &str = "/rpc/parity/fixture";

/// Calls to one server as its owner (the runtime file's bearer token).
pub struct ServerClient {
    runtime: tokio::runtime::Runtime,
    http: reqwest::Client,
    url: String,
    owner_token: String,
}

impl ServerClient {
    pub fn new(url: &str, owner_token: &str) -> Result<Self> {
        Ok(Self {
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .context("start the HTTP runtime")?,
            http: reqwest::Client::new(),
            url: url.trim_end_matches('/').to_string(),
            owner_token: owner_token.to_string(),
        })
    }

    /// The server a runtime file names.
    pub fn for_runtime(runtime: &RuntimeFile) -> Result<Self> {
        Self::new(&runtime.url, &runtime.owner_token)
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Send `body` and return the answer's JSON (`null` for an empty body);
    /// any status other than 2xx is an error carrying the server's text.
    pub fn send(&self, method: reqwest::Method, path: &str, body: Option<&Value>) -> Result<Value> {
        let mut request = self
            .http
            .request(method.clone(), format!("{}{path}", self.url))
            .bearer_auth(&self.owner_token);
        if let Some(body) = body {
            request = request.json(body);
        }
        self.runtime.block_on(async {
            let response = request
                .send()
                .await
                .with_context(|| format!("{method} {path}"))?;
            let status = response.status();
            let text = response
                .text()
                .await
                .with_context(|| format!("read the answer to {method} {path}"))?;
            if !status.is_success() {
                bail!("{method} {path} answered {status}: {}", text.trim());
            }
            if text.trim().is_empty() {
                return Ok(Value::Null);
            }
            serde_json::from_str(&text)
                .with_context(|| format!("decode the answer to {method} {path}"))
        })
    }

    /// Import a fixture document into the server's (fresh) database.
    pub fn import_fixture(&self, document: &Value) -> Result<Value> {
        self.send(reqwest::Method::POST, FIXTURE_IMPORT_ROUTE, Some(document))
            .context("import the fixture")
    }

    /// A short-lived token that `GET /auth/handoff?token=` turns into a
    /// browser session.
    pub fn mint_handoff(&self) -> Result<String> {
        let answer = self.send(reqwest::Method::POST, "/auth/handoff", None)?;
        answer["token"]
            .as_str()
            .map(str::to_string)
            .context("the handoff answer has no token")
    }
}

impl SceneServer for ServerClient {
    fn apply_appearance(&mut self, theme: Theme, locale: Locale) -> Result<()> {
        self.send(
            reqwest::Method::PUT,
            server_contract::paths::PREFERENCES_APPEARANCE,
            Some(&json!({ "theme": theme.as_str() })),
        )?;
        self.send(
            reqwest::Method::PUT,
            server_contract::paths::PREFERENCES,
            Some(&json!({ "language": locale.as_str() })),
        )?;
        Ok(())
    }

    fn apply_ui_state(&mut self, ui_state: &serde_json::Map<String, Value>) -> Result<()> {
        self.send(
            reqwest::Method::PUT,
            server_contract::paths::UI_STATE,
            Some(&Value::Object(ui_state.clone())),
        )?;
        Ok(())
    }

    fn create_approval(
        &mut self,
        task_run_id: &str,
        tool_name: &str,
        tool_input: &Value,
    ) -> Result<()> {
        self.send(
            reqwest::Method::POST,
            server_contract::paths::APPROVALS,
            Some(&json!({
                "task_run_id": task_run_id,
                "tool_name": tool_name,
                "tool_input": tool_input,
            })),
        )?;
        Ok(())
    }
}

/// A profile the fixture was imported into.
#[derive(Debug, Clone, PartialEq)]
pub struct MaterializedProfile {
    pub prepared: PreparedProfile,
    /// The import's own count of what it wrote.
    pub import: Value,
}

/// Materialize the fixture of `spec` into the fresh directory `profile`:
/// the repository and worktrees on disk, then the fixture document through
/// `server`'s import (a `parity-fixture` build), and last the
/// `fixture-revision` file that marks the profile as a fixture.
pub fn materialize_fixture(
    spec: &Path,
    server: &Path,
    profile: &Path,
    clock: &mut impl PollClock,
    timeout: Duration,
) -> Result<MaterializedProfile> {
    let document: Value = crate::load_json(&spec.join(FIXTURE_FILE))?;
    let prepared = prepare_profile(spec, profile)?;
    let running = IsolatedServer::start(server, profile, None, clock, timeout)?;
    let import = ServerClient::for_runtime(&running.runtime)?
        .import_fixture(&document)
        .with_context(|| format!("server log: {}", running.log().display()))?;
    running.stop()?;
    let revision_path = profile.join(REVISION_FILE);
    std::fs::write(&revision_path, format!("{}\n", prepared.revision))
        .with_context(|| format!("write {}", revision_path.display()))?;
    Ok(MaterializedProfile { prepared, import })
}

/// Every row of the profile's database as text: tables by name, each with
/// its columns and its rows sorted, the profile's own path written as
/// `<profile>` so profiles at different paths compare equal. Read with the
/// Python standard library's SQLite module (`python3` on the PATH).
///
/// `_sqlx_migrations` keeps its identity columns only: when and how long a
/// migration ran is the run's, not the fixture's.
pub fn database_rows(profile: &Path) -> Result<String> {
    const DUMP: &str = r#"
import json, sqlite3, sys
database, profile = sys.argv[1], sys.argv[2]
connection = sqlite3.connect("file:" + database + "?mode=ro", uri=True)
skipped = {"_sqlx_migrations": {"installed_on", "execution_time"}}
lines = []
tables = connection.execute(
    "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
for (table,) in tables.fetchall():
    columns = [row[1] for row in connection.execute('PRAGMA table_info("%s")' % table)]
    kept = [column for column in columns if column not in skipped.get(table, set())]
    lines.append(json.dumps({"table": table, "columns": kept}, ensure_ascii=False))
    selected = ", ".join('"%s"' % column for column in kept)
    rows = []
    for row in connection.execute('SELECT %s FROM "%s"' % (selected, table)):
        values = [{"blob": value.hex()} if isinstance(value, bytes) else value for value in row]
        rows.append(json.dumps(values, ensure_ascii=False))
    lines.extend(sorted(rows))
sys.stdout.write("\n".join(lines).replace(profile, "<profile>") + "\n")
"#;
    let database = profile.join(PROFILE_DATABASE);
    if !database.is_file() {
        bail!("{} has no database", profile.display());
    }
    let output = process::std_command("python3")
        .arg("-I")
        .arg("-c")
        .arg(DUMP)
        .arg(&database)
        .arg(profile)
        .output()
        .context("run python3 to read the database")?;
    if !output.status.success() {
        bail!(
            "reading {} failed: {}",
            database.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    String::from_utf8(output.stdout).context("the database dump is not UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::web_suite::SystemPollClock;

    #[test]
    fn the_server_environment_drops_every_chro_variable() {
        let inherited = [
            ("PATH", "/usr/bin"),
            ("CHRO_RUNTIME_FILE", "/Users/me/.chro/runtime.json"),
            ("CHRO_OWNER_TOKEN", "secret"),
            ("CHRO_TASK_ID", "task"),
            ("HOME", "/Users/me"),
        ]
        .map(|(name, value)| (OsString::from(name), OsString::from(value)));
        let environment =
            server_environment(inherited, Path::new("/profile"), Some(Path::new("/bundle")));
        let names: Vec<String> = environment
            .iter()
            .map(|(name, value)| format!("{}={}", name.to_string_lossy(), value.to_string_lossy()))
            .collect();
        assert_eq!(
            names,
            vec![
                "PATH=/usr/bin",
                "HOME=/Users/me",
                "CHRO_CONFIG_PATH=/profile/config.json",
                "CHRO_ASSET_DIR=/profile/assets",
                "CHRO_WEB_BUNDLE=/bundle"
            ]
        );
        assert_eq!(
            server_environment(Vec::new(), Path::new("/profile"), None).len(),
            2,
            "the config path and asset directory are always the profile's"
        );
    }

    /// A stand-in server: publishes `runtime.json` next to `--db-path` with
    /// its own pid, records its arguments and environment, and waits.
    #[cfg(unix)]
    fn stand_in_server(directory: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let script = directory.join("server.sh");
        std::fs::write(
            &script,
            r#"#!/bin/sh
db="$2"
dir=$(dirname "$db")
echo "$@" > "$dir/arguments.txt"
env > "$dir/environment.txt"
cat > "$dir/runtime.json.partial" <<EOF
{"runtime_id":"r","pid":$$,"url":"http://127.0.0.1:43210","owner_token":"owner","version":"0","contract_rev":"0","started_at":"2026-12-05T00:00:00Z"}
EOF
mv "$dir/runtime.json.partial" "$dir/runtime.json"
exec sleep 30
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    #[cfg(unix)]
    #[test]
    fn an_isolated_server_is_found_through_its_own_runtime_file() {
        let directory = tempfile::tempdir().unwrap();
        let profile = directory.path().join("profile");
        std::fs::create_dir(&profile).unwrap();
        // A file left by an earlier server on the profile is not trusted.
        std::fs::write(
            profile.join("runtime.json"),
            r#"{"runtime_id":"old","pid":1,"url":"http://127.0.0.1:1","owner_token":"stale","version":"0","contract_rev":"0","started_at":"2026-12-04T00:00:00Z"}"#,
        )
        .unwrap();
        let server = IsolatedServer::start(
            &stand_in_server(directory.path()),
            &profile,
            Some(Path::new("/bundle")),
            &mut crate::web_suite::SystemPollClock::default(),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(server.url(), "http://127.0.0.1:43210");
        assert_eq!(server.owner_token(), "owner");
        assert_eq!(
            std::fs::read_to_string(profile.join("arguments.txt"))
                .unwrap()
                .trim(),
            format!(
                "--db-path {} --port 0 --no-open --mobile-port 0",
                profile.join(PROFILE_DATABASE).display()
            )
        );
        let environment = std::fs::read_to_string(profile.join("environment.txt")).unwrap();
        assert!(environment.contains("CHRO_WEB_BUNDLE=/bundle"));
        assert!(environment.contains(&format!(
            "CHRO_CONFIG_PATH={}",
            profile.join(PROFILE_CONFIG).display()
        )));
        server.stop().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_server_that_exits_before_publishing_fails_with_its_log() {
        use std::os::unix::fs::PermissionsExt as _;
        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("server.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\necho 'database is locked' >&2\nexit 3\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let profile = directory.path().join("profile");
        std::fs::create_dir(&profile).unwrap();
        let error = match IsolatedServer::start(
            &script,
            &profile,
            None,
            &mut crate::web_suite::SystemPollClock::default(),
            Duration::from_secs(10),
        ) {
            Ok(_) => panic!("the server exited"),
            Err(error) => format!("{error:#}"),
        };
        assert!(error.contains("database is locked"), "{error}");
    }

    #[cfg(unix)]
    fn import_projects(database: &Path, body: &Value) -> Result<Value> {
        let profile = database.parent().unwrap();
        let mut connection = rusqlite::Connection::open(database)?;
        let transaction = connection.transaction()?;
        transaction.execute(
            "CREATE TABLE project_records (id TEXT, git_repo_path TEXT)",
            [],
        )?;
        let projects = body["projects"].as_array().context("missing projects")?;
        for project in projects {
            let id = project["id"].as_str().context("missing project id")?;
            let repo = project["repository"]
                .as_str()
                .context("missing repository")?;
            transaction.execute(
                "INSERT INTO project_records VALUES (?, ?)",
                rusqlite::params![id, profile.join(repo).to_string_lossy()],
            )?;
        }
        transaction.commit()?;
        Ok(json!({"projects": projects.len()}))
    }

    // Re-exec this test binary so the listener is the child we kill and reap.
    #[cfg(unix)]
    #[test]
    fn http_stand_in() -> Result<()> {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let Some(database) = std::env::var_os("CHRO_TEST_DATABASE") else {
            let profile = tempfile::tempdir()?;
            let server = IsolatedServer::start(
                &std::env::current_exe()?,
                profile.path(),
                None,
                &mut SystemPollClock::default(),
                Duration::from_secs(10),
            )?;
            let address = server.url().strip_prefix("http://").unwrap().to_owned();
            assert_eq!(server.child.id(), server.runtime().pid);
            server.stop()?;
            assert!(std::net::TcpStream::connect(address).is_err());
            return Ok(());
        };
        let database = Path::new(&database);
        let profile = database.parent().unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        runtime_file::write_private_json(
            &runtime_file::path_for_database(database),
            &json!({
                "runtime_id": "r", "pid": std::process::id(),
                "url": format!("http://{}", listener.local_addr()?),
                "owner_token": "owner", "version": "0", "contract_rev": "0",
                "started_at": "2026-12-05T00:00:00Z"
            }),
        )?;
        let mut log = std::fs::File::create(profile.join("requests.jsonl"))?;
        for stream in listener.incoming() {
            let mut stream = stream?;
            let mut reader = BufReader::new(&stream);
            let mut request = String::new();
            reader.read_line(&mut request)?;
            let mut parts = request.split_whitespace();
            let method = parts.next().context("missing method")?;
            let path = parts.next().context("missing path")?;
            let mut authorization = None;
            let mut length = 0;
            for line in reader.by_ref().lines() {
                let line = line?;
                if line.is_empty() {
                    break;
                }
                let (name, value) = line.split_once(':').context("invalid header")?;
                if name.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse()?;
                } else if name.eq_ignore_ascii_case("authorization") {
                    authorization = Some(value.trim().to_owned());
                }
            }
            let mut bytes = vec![0; length];
            reader.read_exact(&mut bytes)?;
            let body = if bytes.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&bytes)?
            };
            let record = json!({
                "method": method, "path": path, "authorization": authorization, "body": body
            });
            writeln!(log, "{record}")?;
            let answer = match path {
                FIXTURE_IMPORT_ROUTE => import_projects(database, &body)?,
                "/auth/handoff" => json!({"token": "handoff-1", "expires_in": 60}),
                _ => json!({}),
            };
            let data = answer.to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",
                data.len()
            )?;
        }
        Ok(())
    }

    #[cfg(unix)]
    fn requests(profile: &Path) -> Vec<Value> {
        std::fs::read_to_string(profile.join("requests.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn scene_state_is_set_through_the_servers_own_routes() {
        let directory = tempfile::tempdir().unwrap();
        let profile = directory.path().join("profile");
        std::fs::create_dir(&profile).unwrap();
        let server = IsolatedServer::start(
            &std::env::current_exe().unwrap(),
            &profile,
            None,
            &mut SystemPollClock::default(),
            Duration::from_secs(10),
        )
        .unwrap();
        let mut client = ServerClient::for_runtime(&server.runtime).unwrap();
        client.apply_appearance(Theme::Dark, Locale::Ja).unwrap();
        client
            .apply_ui_state(&serde_json::Map::from_iter([(
                ONBOARDING_COMPLETE_KEY.to_string(),
                Value::Bool(false),
            )]))
            .unwrap();
        client
            .create_approval("run-1", "Bash", &json!({ "command": "git status" }))
            .unwrap();
        assert_eq!(client.mint_handoff().unwrap(), "handoff-1");
        server.stop().unwrap();

        let seen: Vec<(String, String, Value)> = requests(&profile)
            .into_iter()
            .map(|request| {
                assert_eq!(request["authorization"], "Bearer owner");
                (
                    request["method"].as_str().unwrap().to_string(),
                    request["path"].as_str().unwrap().to_string(),
                    request["body"].clone(),
                )
            })
            .collect();
        let expected =
            |method: &str, path: &str, body: Value| (method.to_string(), path.to_string(), body);
        assert_eq!(
            seen,
            vec![
                expected(
                    "PUT",
                    "/rpc/preferences/appearance",
                    json!({ "theme": "dark" })
                ),
                expected("PUT", "/rpc/preferences", json!({ "language": "ja" })),
                expected(
                    "PUT",
                    "/rpc/ui-state",
                    json!({ ONBOARDING_COMPLETE_KEY: false })
                ),
                expected(
                    "POST",
                    "/rpc/approvals",
                    json!({ "task_run_id": "run-1", "tool_name": "Bash",
                            "tool_input": { "command": "git status" } })
                ),
                expected("POST", "/auth/handoff", Value::Null),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn materializing_twice_gives_identical_rows_and_revision() {
        let spec = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/20261204-web-parity");
        let directory = tempfile::tempdir().unwrap();
        let server = std::env::current_exe().unwrap();
        let mut profiles = Vec::new();
        for name in ["first", "second"] {
            let profile = directory.path().join(name);
            let materialized = materialize_fixture(
                &spec,
                &server,
                &profile,
                &mut SystemPollClock::default(),
                Duration::from_secs(10),
            )
            .unwrap();
            assert_eq!(materialized.import, json!({ "projects": 1 }));
            let imports: Vec<Value> = requests(&profile)
                .into_iter()
                .filter(|request| request["path"] == FIXTURE_IMPORT_ROUTE)
                .collect();
            assert_eq!(imports.len(), 1);
            assert_eq!(
                imports[0]["body"],
                crate::load_json::<Value>(&spec.join(FIXTURE_FILE)).unwrap()
            );
            assert_eq!(
                std::fs::read_to_string(profile.join(REVISION_FILE)).unwrap(),
                format!("{}\n", materialized.prepared.revision)
            );
            profiles.push((profile, materialized));
        }
        assert_eq!(profiles[0].1, profiles[1].1);
        let first = database_rows(&profiles[0].0).unwrap();
        assert_eq!(first, database_rows(&profiles[1].0).unwrap());
        assert!(first.contains("<profile>/repo"), "{first}");
        assert!(
            !first.contains(&directory.path().display().to_string()),
            "{first}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_import_leaves_no_fixture_revision() {
        use std::os::unix::fs::PermissionsExt as _;
        let directory = tempfile::tempdir().unwrap();
        let spec = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/20261204-web-parity");
        // Publishes a runtime file but answers nothing: the import fails.
        let script = directory.path().join("mute.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\ndir=$(dirname \"$2\")\nprintf '{\"runtime_id\":\"r\",\"pid\":%s,\"url\":\"http://127.0.0.1:9\",\"owner_token\":\"o\",\"version\":\"0\",\"contract_rev\":\"0\",\"started_at\":\"2026-12-05T00:00:00Z\"}' $$ > \"$dir/runtime.json\"\nexec sleep 30\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let profile = directory.path().join("profile");
        let error = materialize_fixture(
            &spec,
            &script,
            &profile,
            &mut SystemPollClock::default(),
            Duration::from_secs(10),
        )
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("import the fixture"),
            "{error:#}"
        );
        assert!(!profile.join(REVISION_FILE).exists());
    }
}
