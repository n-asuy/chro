use db::{models::ProjectRecord, DBService};
use events::{EventResources, EventService};

pub async fn setup_with_reader() -> (EventService, DBService, DBService, tempfile::TempDir) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("test.db");
    let resources = EventResources::new();
    let reader = DBService::new_with_path(&path).await.unwrap();
    let hook = EventService::create_hook(&resources, reader.clone());
    let writer = DBService::new_with_path_and_hook(&path, hook)
        .await
        .unwrap();
    (
        EventService::new(writer.clone(), resources),
        writer,
        reader,
        temp,
    )
}

pub async fn setup() -> (EventService, DBService, tempfile::TempDir) {
    let (events, writer, _, temp) = setup_with_reader().await;
    (events, writer, temp)
}

pub async fn create_project(db: &DBService, name: &str) -> ProjectRecord {
    let project = ProjectRecord::new(name, format!("/tmp/{name}"));
    sqlx::query("INSERT INTO project_records (id, name, git_repo_path, created_at, updated_at) VALUES (?, ?, ?, ?, ?)")
        .bind(project.id).bind(&project.name).bind(&project.git_repo_path)
        .bind(project.created_at).bind(project.updated_at)
        .execute(db.pool()).await.unwrap();
    project
}

pub async fn inserted(
    receiver: &mut tokio::sync::broadcast::Receiver<log_types::LogEntry>,
    path: &str,
) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let log_types::LogEntry::JsonPatch(value) = receiver.recv().await.unwrap() {
                let patch: json_patch::Patch = serde_json::from_value(value).unwrap();
                if patch.0.iter().any(|operation| {
                    matches!(operation,
                        json_patch::PatchOperation::Add(add) if add.path == path
                    )
                }) {
                    return;
                }
            }
        }
    })
    .await
    .expect("initial insert is broadcast before testing the update");
}
