//! Verify the worktree revision guard through the real HTTP route.

use super::support::Workspace;

#[tokio::test]
async fn worktree_saves_reject_agent_changes_and_return_the_new_revision() {
    let directory = tempfile::tempdir().unwrap();
    let Workspace {
        server: _server,
        runtime,
        pool,
        project,
        worktree,
        checkout,
        ..
    } = Workspace::new(directory.path(), "Revision fixture").await;
    let task = db::models::TaskRecord::new(project.id, "Revision fixture", None);
    task.insert(&pool).await.unwrap();
    let mut run = db::models::TaskRun::new_local(task.id, None);
    run.workspace_path = Some(worktree.to_string_lossy().into_owned());
    run.container_ref = run.workspace_path.clone();
    run.status = db::types::RunStatus::Completed;
    run.insert(&pool).await.unwrap();
    let client = reqwest::Client::new();
    let endpoint = format!("{}/rpc/task-runs/{}/file", runtime.url, run.id);
    let before: serde_json::Value = client
        .get(&endpoint)
        .bearer_auth(&runtime.owner_token)
        .query(&[("relative_path", "note.md")])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(before["file"]["revision"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    std::fs::write(worktree.join("note.md"), "agent\n").unwrap();
    let stale = serde_json::json!({"relative_path":"note.md", "content":"user\n", "expected_revision": before["file"]["revision"]});
    let conflict = client
        .put(&endpoint)
        .bearer_auth(&runtime.owner_token)
        .json(&stale)
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), 409);
    assert!(conflict
        .text()
        .await
        .unwrap()
        .contains("file revision conflict"));
    assert_eq!(
        std::fs::read_to_string(worktree.join("note.md")).unwrap(),
        "agent\n"
    );
    let current: serde_json::Value = client
        .get(&endpoint)
        .bearer_auth(&runtime.owner_token)
        .query(&[("relative_path", "note.md")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let saved: serde_json::Value = client.put(&endpoint).bearer_auth(&runtime.owner_token)
        .json(&serde_json::json!({"relative_path":"note.md", "content":"merged\n", "expected_revision": current["file"]["revision"]}))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_ne!(saved["file"]["revision"], current["file"]["revision"]);
    assert_eq!(
        std::fs::read_to_string(worktree.join("note.md")).unwrap(),
        "merged\n"
    );
    assert_eq!(
        std::fs::read_to_string(checkout.join("note.md")).unwrap(),
        "project\n"
    );

    // The project, ad-hoc workspace and task-run routes must all carry the
    // revision into the filesystem transaction, including simultaneous saves.
    for (endpoint, root, workspace_route) in [
        (
            format!("{}/rpc/projects/{}/file", runtime.url, project.id),
            &checkout,
            false,
        ),
        (
            format!("{}/rpc/filesystem/workspace-file", runtime.url),
            &checkout,
            true,
        ),
        (endpoint, &worktree, false),
    ] {
        let target = root.join("guarded.md");
        std::fs::write(&target, "before\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{symlink, PermissionsExt};
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o751)).unwrap();
            let link = root.join("save-link.md");
            if link.symlink_metadata().is_ok() {
                std::fs::remove_file(&link).unwrap();
            }
            symlink("guarded.md", link).unwrap();
        }
        let relative = if cfg!(unix) {
            "save-link.md"
        } else {
            "guarded.md"
        };
        let mut query = vec![("relative_path", relative.to_string())];
        if workspace_route {
            query.push(("abs_path", root.to_string_lossy().into_owned()));
        }
        let before: serde_json::Value = client
            .get(&endpoint)
            .bearer_auth(&runtime.owner_token)
            .query(&query)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let payload = serde_json::json!({
            "abs_path": root, "relative_path": relative, "content": "saved\n",
            "expected_revision": before["file"]["revision"]
        });
        let (first, second) = tokio::join!(
            client
                .put(&endpoint)
                .bearer_auth(&runtime.owner_token)
                .json(&payload)
                .send(),
            client
                .put(&endpoint)
                .bearer_auth(&runtime.owner_token)
                .json(&payload)
                .send(),
        );
        let mut statuses = [
            first.unwrap().status().as_u16(),
            second.unwrap().status().as_u16(),
        ];
        statuses.sort();
        assert_eq!(statuses, [200, 409], "{endpoint}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "saved\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&target).unwrap().permissions().mode() & 0o7777,
                0o751
            );
            assert_eq!(
                std::fs::read_link(root.join("save-link.md")).unwrap(),
                std::path::Path::new("guarded.md")
            );
        }
        let legacy =
            serde_json::json!({"abs_path": root, "relative_path": relative, "content": "legacy\n"});
        client
            .put(&endpoint)
            .bearer_auth(&runtime.owner_token)
            .json(&legacy)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "legacy\n");
    }
}
