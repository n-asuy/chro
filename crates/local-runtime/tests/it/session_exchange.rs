use chrono::{Duration, Utc};
use db::models::{AgentProfile, ProjectRecord, TaskRecord, TaskRun};
use local_runtime::LocalRuntime;
use runtime::Runtime;
use uuid::Uuid;

async fn insert_task(runtime: &LocalRuntime) -> Uuid {
    let project = ProjectRecord::ensure_with_name_hint(runtime.db().pool(), "/tmp/repo", None)
        .await
        .unwrap();
    let task = TaskRecord::new(project.id, "test task", None);
    task.insert(runtime.db().pool()).await.unwrap();
    task.id
}

async fn insert_run(runtime: &LocalRuntime, task_id: Uuid) -> Uuid {
    let run = TaskRun::new_local(task_id, None);
    run.insert(runtime.db().pool()).await.unwrap();
    run.id
}

async fn insert_session(
    runtime: &LocalRuntime,
    task_id: Uuid,
    run_id: Option<Uuid>,
    prompt: &str,
    age: Duration,
) -> Uuid {
    let session_id = Uuid::new_v4();
    let at = Utc::now() - age;
    let profile = AgentProfile::ensure_default_desktop_profile(runtime.db().pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO task_sessions (id, task_id, task_run_id, agent_profile_id, prompt, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(session_id)
    .bind(task_id)
    .bind(run_id)
    .bind(profile)
    .bind(prompt)
    .bind(at)
    .bind(at)
    .execute(runtime.db().pool())
    .await
    .unwrap();
    session_id
}

fn assistant_line(text: &str) -> String {
    format!(
        r#"{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"text","text":"{text}"}}]}}}}"#
    )
}

#[tokio::test]
async fn returns_requested_turn_and_rejects_foreign_sessions() {
    let _env = super::support::environment().await;
    let temp = tempfile::tempdir().unwrap();
    super::support::configure(&temp);
    let runtime = super::support::bootstrap_runtime(&temp).await;
    let task_id = insert_task(&runtime).await;
    let first_run = insert_run(&runtime, task_id).await;
    let second_run = insert_run(&runtime, task_id).await;
    let first = insert_session(
        &runtime,
        task_id,
        Some(first_run),
        "first prompt",
        Duration::minutes(10),
    )
    .await;
    let second = insert_session(
        &runtime,
        task_id,
        Some(second_run),
        "second prompt",
        Duration::minutes(5),
    )
    .await;
    runtime
        .append_stdout(first_run, assistant_line("first reply"))
        .await
        .unwrap();
    runtime
        .append_stdout(second_run, assistant_line("second reply"))
        .await
        .unwrap();

    let exchange = runtime
        .task_session_exchange(task_id, first)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(exchange.user.as_deref(), Some("first prompt"));
    assert_eq!(exchange.assistant.as_deref(), Some("first reply"));
    assert_ne!(first, second);

    let other_task = insert_task(&runtime).await;
    let foreign = insert_session(&runtime, other_task, None, "foreign", Duration::minutes(1)).await;
    assert!(runtime
        .task_session_exchange(task_id, foreign)
        .await
        .unwrap()
        .is_none());
}
