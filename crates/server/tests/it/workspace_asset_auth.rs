//! Verify cookie asset confinement through the real HTTP authentication boundary.

use super::support::{Server, Workspace};

struct Fixture {
    _directory: tempfile::TempDir,
    _server: Server,
    root: std::path::PathBuf,
    outside: std::path::PathBuf,
    url: String,
    token: String,
    client: reqwest::Client,
    pool: sqlx::SqlitePool,
    project: db::models::ProjectRecord,
}
impl Fixture {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let Workspace {
            server,
            runtime,
            pool,
            project,
            checkout,
            ..
        } = Workspace::new(directory.path(), "Asset fixture").await;
        let outside = directory.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "secret").unwrap();
        std::fs::write(checkout.join("sibling.txt"), "sibling").unwrap();
        Self {
            root: checkout,
            outside,
            url: runtime.url,
            token: runtime.owner_token,
            client: reqwest::Client::new(),
            pool,
            project,
            _directory: directory,
            _server: server,
        }
    }
    fn asset(&self, root: &std::path::Path, path: &str) -> String {
        use base64::Engine as _;
        format!(
            "{}/rpc/filesystem/workspace-asset/{}/{}",
            self.url,
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(root.to_str().unwrap()),
            path
        )
    }
    async fn cookie(&self, root: &std::path::Path) -> String {
        let response = self
            .client
            .get(self.asset(root, "note.md?editor_shell=true"))
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success());
        response
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    }
}
#[tokio::test]
async fn workspace_asset_cookie_rejects_unregistered_and_filesystem_roots() {
    let fixture = Fixture::new().await;
    for root in [&fixture.outside, std::path::Path::new("/")] {
        let path = if root == std::path::Path::new("/") {
            fixture
                .outside
                .join("secret.txt")
                .to_string_lossy()
                .trim_start_matches('/')
                .to_owned()
        } else {
            "secret.txt".to_owned()
        };
        for shell in [path.clone(), format!("{path}?editor_shell=true")] {
            let response = fixture
                .client
                .get(fixture.asset(root, &shell))
                .bearer_auth(&fixture.token)
                .send()
                .await
                .unwrap();
            assert!(
                response.headers().get("set-cookie").is_none(),
                "cookie issued for {}",
                root.display()
            );
            assert!(!response.status().is_success());
        }
    }
}
#[tokio::test]
async fn workspace_asset_cookie_reads_siblings_but_rejects_traversal_and_symlink_escape() {
    let fixture = Fixture::new().await;
    let cookie = fixture.cookie(&fixture.root).await;
    let sibling = fixture
        .client
        .get(fixture.asset(&fixture.root, "sibling.txt"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(sibling.status(), 200);
    assert_eq!(sibling.text().await.unwrap(), "sibling");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&fixture.outside, fixture.root.join("escape")).unwrap();
    for path in [
        "../outside/secret.txt",
        "%2e%2e/outside/secret.txt",
        "%252e%252e/outside/secret.txt",
        "%2e%2e%2foutside%2fsecret.txt",
        "escape/secret.txt",
    ] {
        let response = fixture
            .client
            .get(fixture.asset(&fixture.root, path))
            .header("cookie", &cookie)
            .send()
            .await
            .unwrap();
        assert!(!response.status().is_success(), "escaped with {path}");
    }
    let response = fixture
        .client
        .get(fixture.asset(&fixture.outside, "secret.txt"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 401);
}
#[tokio::test]
async fn workspace_asset_cookie_uses_persisted_attached_roots_and_run_worktrees() {
    let fixture = Fixture::new().await;
    std::fs::write(fixture.outside.join("note.md"), "attached").unwrap();
    let key = format!("files-extra-worktrees-{}", fixture.project.id);
    fixture
        .client
        .put(format!("{}/rpc/ui-state", fixture.url))
        .bearer_auth(&fixture.token)
        .json(
            &serde_json::json!({key.clone(): {"version":1,"worktrees":[{"absolutePath":fixture.outside},{"absolutePath":"/"}]}}),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let _cookie = fixture.cookie(&fixture.outside).await;
    let response = fixture
        .client
        .get(
            fixture.asset(
                std::path::Path::new("/"),
                fixture
                    .outside
                    .join("secret.txt")
                    .to_string_lossy()
                    .trim_start_matches('/'),
            ),
        )
        .bearer_auth(&fixture.token)
        .send()
        .await
        .unwrap();
    assert!(!response.status().is_success());
    assert!(response.headers().get("set-cookie").is_none());
    let task = db::models::TaskRecord::new(fixture.project.id, "Asset fixture", None);
    task.insert(&fixture.pool).await.unwrap();
    let mut run = db::models::TaskRun::new_local(task.id, None);
    let worktree = fixture._directory.path().join("worktree");
    std::fs::write(worktree.join("sibling.txt"), "worktree").unwrap();
    run.workspace_path = Some(worktree.to_string_lossy().into_owned());
    run.container_ref = run.workspace_path.clone();
    run.insert(&fixture.pool).await.unwrap();
    let cookie = fixture.cookie(&worktree).await;
    let response = fixture
        .client
        .get(fixture.asset(&worktree, "sibling.txt"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    fixture
        .client
        .put(format!("{}/rpc/ui-state", fixture.url))
        .bearer_auth(&fixture.token)
        .json(&serde_json::json!({key:null}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let response = fixture
        .client
        .get(fixture.asset(&fixture.outside, "note.md"))
        .header("cookie", cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 401);
}

#[tokio::test]
async fn project_asset_cookie_cannot_use_an_explicit_external_absolute_path() {
    let fixture = Fixture::new().await;
    let prefix = format!("{}/rpc/projects/{}/asset/", fixture.url, fixture.project.id);
    let response = fixture
        .client
        .get(format!("{prefix}note.md?editor_shell=true"))
        .bearer_auth(&fixture.token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let cookie = response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let outside = fixture
        .outside
        .join("secret.txt")
        .to_string_lossy()
        .replace('/', "%2F");
    let response = fixture
        .client
        .get(format!("{prefix}{outside}"))
        .header("cookie", cookie)
        .send()
        .await
        .unwrap();
    assert!(!response.status().is_success());
}

#[tokio::test]
async fn explicit_external_binary_reads_require_bearer_and_never_issue_asset_cookies() {
    let fixture = Fixture::new().await;
    let endpoint = format!(
        "{}/rpc/projects/{}/binary-file",
        fixture.url, fixture.project.id
    );
    let path = fixture
        .outside
        .join("secret.txt")
        .to_string_lossy()
        .into_owned();
    let response = fixture
        .client
        .get(&endpoint)
        .query(&[("relative_path", &path)])
        .bearer_auth(&fixture.token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(response.headers().get("set-cookie").is_none());
    assert_eq!(response.text().await.unwrap(), "secret");
    let cookie = fixture.cookie(&fixture.root).await;
    let response = fixture
        .client
        .get(&endpoint)
        .query(&[("relative_path", &path)])
        .header("cookie", cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 401);
}

#[tokio::test]
async fn smoke_contained_assets_hide_traversal_and_symlink_rejections_as_not_found() {
    let fixture = Fixture::new().await;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&fixture.outside, fixture.root.join("escape")).unwrap();
    let prefixes = [
        fixture.asset(&fixture.root, ""),
        format!("{}/rpc/projects/{}/asset/", fixture.url, fixture.project.id),
    ];
    let task = db::models::TaskRecord::new(fixture.project.id, "Asset status", None);
    task.insert(&fixture.pool).await.unwrap();
    let mut run = db::models::TaskRun::new_local(task.id, None);
    run.workspace_path = Some(fixture.root.to_string_lossy().into_owned());
    run.container_ref = run.workspace_path.clone();
    run.insert(&fixture.pool).await.unwrap();
    let mut prefixes = prefixes.to_vec();
    prefixes.push(format!("{}/rpc/task-runs/{}/asset/", fixture.url, run.id));
    for prefix in prefixes {
        let shell = fixture
            .client
            .get(format!("{prefix}note.md?editor_shell=true"))
            .bearer_auth(&fixture.token)
            .send()
            .await
            .unwrap();
        assert_eq!(shell.status(), 200);
        let cookie = shell.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        for path in [
            "%2e%2e%2foutside%2fsecret.txt",
            "escape/secret.txt",
            "missing.txt",
        ] {
            for bearer in [false, true] {
                let request = fixture.client.get(format!("{prefix}{path}"));
                let request = if bearer {
                    request.bearer_auth(&fixture.token)
                } else {
                    request.header("cookie", cookie)
                };
                let response = request.send().await.unwrap();
                assert_eq!(response.status(), 404, "{prefix}{path}, bearer={bearer}");
                assert!(response.headers().get("set-cookie").is_none());
                assert!(!response.text().await.unwrap().contains("secret"));
            }
        }
        assert_eq!(
            fixture
                .client
                .get(format!("{prefix}sibling.txt"))
                .header("cookie", cookie)
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
    }
}

#[tokio::test]
async fn native_svg_and_html_previews_share_read_only_asset_scope() {
    let fixture = Fixture::new().await;
    let prefix = format!("{}/rpc/projects/{}/asset/", fixture.url, fixture.project.id);
    let script = "<script>document.title = 'loaded'</script>";
    for (file, element) in [("index.html", "html"), ("map.svg", "svg")] {
        std::fs::write(
            fixture.root.join(file),
            format!("<{element}>{script}</{element}>"),
        )
        .unwrap();
        let response = fixture
            .client
            .get(format!("{prefix}{file}?preview_bridge=native"))
            .bearer_auth(&fixture.token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert!(response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/html"));
        let grant = response.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .to_owned();
        assert!(grant.contains(&format!(
            "Path=/rpc/projects/{}/asset/;",
            fixture.project.id
        )));
        assert!(grant.contains("HttpOnly"));
        assert!(response.text().await.unwrap().contains(script));
        let cookie = grant.split(';').next().unwrap();
        let sibling = fixture
            .client
            .get(format!("{prefix}sibling.txt"))
            .header("cookie", cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(sibling.text().await.unwrap(), "sibling");
        for url in [
            format!("{}/rpc/projects", fixture.url),
            fixture.asset(&fixture.outside, "secret.txt"),
        ] {
            let denied = fixture
                .client
                .get(url)
                .header("cookie", cookie)
                .send()
                .await
                .unwrap();
            assert_eq!(denied.status(), 401, "{file}");
        }
        let denied = fixture
            .client
            .post(format!("{}/rpc/preview", fixture.url))
            .header("cookie", cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), 401);
    }
}

#[tokio::test]
async fn external_svg_preview_does_not_grant_directory_access() {
    let fixture = Fixture::new().await;
    let path = fixture.outside.join("external map.svg");
    let source = r#"<svg viewBox="0 0 9 4"><text>External</text></svg>"#;
    std::fs::write(&path, source).unwrap();
    let task = db::models::TaskRecord::new(fixture.project.id, "External SVG", None);
    task.insert(&fixture.pool).await.unwrap();
    let mut run = db::models::TaskRun::new_local(task.id, None);
    run.workspace_path = Some(fixture.root.to_string_lossy().into_owned());
    run.container_ref = run.workspace_path.clone();
    run.insert(&fixture.pool).await.unwrap();
    let cookie = fixture.cookie(&fixture.root).await;
    for scope in [
        format!("projects/{}", fixture.project.id),
        format!("task-runs/{}", run.id),
    ] {
        let endpoint = format!("{}/rpc/{scope}/binary-file", fixture.url);
        let read = || {
            fixture
                .client
                .get(&endpoint)
                .query(&[("relative_path", path.to_str().unwrap())])
        };
        let preview = || read().query(&[("preview_bridge", "native")]);
        let raw = read().bearer_auth(&fixture.token).send().await.unwrap();
        assert_eq!(raw.headers()["content-type"], "image/svg+xml");
        assert_eq!(raw.text().await.unwrap(), source);
        let doc = preview().bearer_auth(&fixture.token).send().await.unwrap();
        assert_eq!(doc.status(), 200);
        assert_eq!(doc.headers()["content-type"], "text/html; charset=utf-8");
        assert!(doc.headers().get("set-cookie").is_none());
        let body = doc.text().await.unwrap();
        assert!(body.starts_with("<!doctype html>") && body.contains(source));
        let denied = preview().header("cookie", &cookie).send().await.unwrap();
        assert_eq!(denied.status(), 401);
    }
}
