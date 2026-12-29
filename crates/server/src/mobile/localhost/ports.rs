//! Only lsof sees process names and paths. Never send a PID or a cwd to the device.
use crate::AppState;
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

#[derive(Clone, Serialize)]
pub(super) struct Port {
    pub port: u16,
    process_name: String,
    project_name: Option<String>,
    worktree_branch: Option<String>,
    url: String,
}

type Root = (PathBuf, String, Option<String>);

#[derive(Default)]
pub(super) struct Cache(Mutex<Option<(Instant, Vec<Port>)>>);

pub(super) fn reserved(state: &AppState) -> Vec<u16> {
    let mut denied = browser::debug_ports();
    denied.push(super::super::listener::DEFAULT_PORT);
    denied.extend(state.mobile().and_then(|hub| hub.port()));
    denied.extend(
        reqwest::Url::parse(&state.identity().url)
            .ok()
            .and_then(|url| url.port()),
    );
    denied
}

pub(super) fn configured(state: &AppState) -> Option<u16> {
    std::env::var("CHRO_MOBILE_PREVIEW_PORT")
        .ok()
        .and_then(|s| super::selected_port(&s))
        .filter(|p| !reserved(state).contains(p))
}

impl Cache {
    #[cfg(test)]
    pub async fn seed(&self, port: u16) {
        *self.0.lock().await = Some((Instant::now(), parse("", "", &[], &[], Some(port))));
    }

    pub async fn list(&self, state: &AppState) -> Vec<Port> {
        let mut cache = self.0.lock().await;
        let denied = reserved(state);
        if let Some((time, ports)) = &*cache {
            if time.elapsed() < Duration::from_secs(2) {
                return ports
                    .iter()
                    .filter(|p| !denied.contains(&p.port))
                    .cloned()
                    .collect();
            }
        }
        let ((listeners, cwd), roots) = tokio::join!(
            async {
                tokio::time::timeout(Duration::from_millis(1500), scan())
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            },
            roots(state)
        );
        let ports = parse(&listeners, &cwd, &roots, &denied, configured(state));
        *cache = Some((Instant::now(), ports.clone()));
        ports
    }
}

async fn roots(state: &AppState) -> Vec<Root> {
    let projects = db::models::ProjectRecord::list_all(state.pool())
        .await
        .unwrap_or_default();
    let trees = db::models::task::Worktree::list(state.pool())
        .await
        .unwrap_or_default();
    let config = state.runtime().current_config().await;
    let mut roots = vec![];
    for project in projects {
        let mut add = |path: &str, branch: Option<String>| {
            if Path::new(path).is_absolute() {
                roots.push((path.into(), project.name.clone(), branch));
            }
        };
        add(&project.git_repo_path, None);
        for tree in trees
            .iter()
            .filter(|t| t.git_repo_path == project.git_repo_path && t.state == "ready")
        {
            if let Some(path) = &tree.path {
                add(path, tree.branch.clone());
            }
        }
        if let Some(extra) = config
            .ui_state
            .get(&format!("files-extra-worktrees-{}", project.id))
        {
            for tree in extra["worktrees"].as_array().into_iter().flatten() {
                if let Some(path) = tree["absolutePath"].as_str() {
                    add(path, tree["branch"].as_str().map(str::to_owned));
                }
            }
        }
    }
    roots
}

#[cfg(unix)]
async fn lsof(args: &[&str]) -> Option<String> {
    let output = process::tokio_command("lsof")
        .args(args)
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    // lsof can exit 1 if even one requested process disappeared.
    (!output.stdout.is_empty()).then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(unix)]
async fn scan() -> Option<(String, String)> {
    // SAFETY: geteuid takes no pointers and has no preconditions.
    let uid = unsafe { libc::geteuid() }.to_string();
    let listeners = lsof(&[
        "-nP",
        "-iTCP",
        "-sTCP:LISTEN",
        "-F",
        "pcn",
        "-a",
        "-u",
        &uid,
    ])
    .await?;
    let pids = listeners
        .lines()
        .filter_map(|line| line.strip_prefix('p')?.parse::<u32>().ok())
        .map(|pid| pid.to_string())
        .collect::<Vec<_>>()
        .join(",");
    if pids.is_empty() {
        return None;
    }
    let cwd = lsof(&["-a", "-p", &pids, "-d", "cwd", "-Fn"])
        .await
        .unwrap_or_default();
    Some((listeners, cwd))
}

#[cfg(not(unix))]
async fn scan() -> Option<(String, String)> {
    None
}

fn parse(
    listeners: &str,
    cwd: &str,
    roots: &[Root],
    denied: &[u16],
    selected: Option<u16>,
) -> Vec<Port> {
    let mut dirs = HashMap::new();
    let mut pid = "";
    for line in cwd.lines() {
        if let Some(p) = line.strip_prefix('p') {
            pid = p;
        }
        if let Some(dir) = line.strip_prefix('n') {
            dirs.insert(pid, Path::new(dir));
        }
    }
    let mut ports = BTreeMap::new();
    let mut name = "";
    let mut excluded = denied.to_vec();
    for line in listeners.lines() {
        if let Some(p) = line.strip_prefix('p') {
            pid = p;
            name = "";
            continue;
        }
        if let Some(c) = line.strip_prefix('c') {
            name = c;
            continue;
        }
        let Some((host, port)) = line.strip_prefix('n').and_then(|n| n.rsplit_once(':')) else {
            continue;
        };
        let Some(port) = super::selected_port(port) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if pid.parse::<u32>().ok() == Some(std::process::id())
            || [
                "chrome",
                "chromium",
                "chro-server",
                "chro-gpui",
                "brave",
                "msedge",
                "microsoft edge",
            ]
            .iter()
            .any(|app| lower.contains(app))
        {
            excluded.push(port);
            continue;
        }
        if !matches!(host, "*" | "0.0.0.0" | "[::]" | "[::1]" | "127.0.0.1") || name.is_empty() {
            continue;
        }
        let root = dirs.get(pid).and_then(|dir| {
            roots
                .iter()
                .filter(|(path, ..)| dir.starts_with(path))
                .max_by_key(|(path, ..)| path.components().count())
        });
        ports.entry(port).or_insert_with(|| Port {
            port,
            process_name: name.into(),
            project_name: root.map(|(_, project, _)| project.clone()),
            worktree_branch: root.and_then(|(_, _, branch)| branch.clone()),
            url: format!("http://localhost:{port}/"),
        });
    }
    if let Some(port) = selected {
        ports.entry(port).or_insert_with(|| Port {
            port,
            process_name: String::new(),
            project_name: None,
            worktree_branch: None,
            url: format!("http://localhost:{port}/"),
        });
    }
    let mut ports: Vec<_> = ports
        .into_values()
        .filter(|p| !excluded.contains(&p.port))
        .collect();
    ports.sort_by_key(|p| {
        (
            Some(p.port) != selected,
            p.worktree_branch.is_none(),
            p.project_name.is_none(),
            p.port,
        )
    });
    ports
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_sockets_tags_nested_worktrees_and_prioritizes_override() {
        let listeners = "p1\ncnode\nn*:5173\nn[::1]:5173\np2\ncruby\nn127.0.0.1:3000\np3\ncChrome\nn127.0.0.1:9211\np4\ncserver\nn*:6768\nn*:6781\nn*:8000\nn*:80\np5\ncnode\nn*:2000\nn192.0.2.1:3003\np6\ncpython\nn*:6000\n";
        let cwd =
            "p1\nfcwd\nn/src/web-app/feat/client\np2\nn/src/web-app\np6\nn/src/web-application";
        let roots = vec![
            ("/src/web-app".into(), "web-app".into(), None),
            (
                "/src/web-app/feat".into(),
                "web-app".into(),
                Some("feat/auth".into()),
            ),
        ];
        let found = parse(listeners, cwd, &roots, &[6768, 6781, 8000], Some(4000));
        assert_eq!(
            found.iter().map(|p| p.port).collect::<Vec<_>>(),
            [4000, 5173, 3000, 2000, 6000]
        );
        assert_eq!(found[1].worktree_branch.as_deref(), Some("feat/auth"));
        assert_eq!(found[1].process_name, "node");
        assert_eq!(found[2].project_name.as_deref(), Some("web-app"));
        assert!(found[4].project_name.is_none());
        assert!(parse(listeners, cwd, &[], &[6768], Some(6768))
            .iter()
            .all(|p| p.port != 6768));
    }
}

#[cfg(all(test, target_os = "linux"))]
#[tokio::test]
#[ignore = "requires lsof and Python in the isolated Linux container"]
async fn real_preview_discovers_registered_worktree_listener() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let app = crate::test_support::app().await;
    let project = app.project("web-app").await;
    let checkout = tempfile::tempdir().unwrap();
    let dir = checkout.path();
    sqlx::query("INSERT INTO worktrees(path, git_repo_path, branch, state) VALUES(?, ?, 'feat/auth', 'ready')")
        .bind(dir.to_str().unwrap()).bind(&project.git_repo_path).execute(app.pool()).await.unwrap();
    let mut child = process::tokio_command("python3")
        .args(["-c", "import socket,time; s=socket.socket(); s.bind(('127.0.0.1',0)); s.listen(); print(s.getsockname()[1],flush=True); time.sleep(5)"])
        .current_dir(dir).kill_on_drop(true).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let port: u16 = output.next_line().await.unwrap().unwrap().parse().unwrap();
    let ports = Cache::default().list(&app.state).await;
    let found = ports.iter().find(|p| p.port == port).unwrap();
    assert_eq!(found.project_name.as_deref(), Some(project.name.as_str()));
    assert_eq!(found.worktree_branch.as_deref(), Some("feat/auth"));
    child.kill().await.unwrap();
}
