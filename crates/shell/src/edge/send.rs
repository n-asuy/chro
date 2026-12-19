//! The same send paths as the native composer, with a target captured before
//! recording/capture begins. Running sessions receive queued messages.

use super::model::Target;
use crate::services::backend::Backend;
use anyhow::Result;
use backend_protocol::{
    ImageUploadMultipart, SendTaskMessageRequest, StartExecutionSessionRequest,
};

pub(crate) async fn send(
    client: &Backend,
    target: Target,
    text: String,
    png: Option<Vec<u8>>,
) -> Result<String> {
    let image = if let Some(bytes) = png {
        Some(
            client
                .upload_image(&ImageUploadMultipart {
                    file_name: "Screen capture.png".into(),
                    mime_type: Some("image/png".into()),
                    bytes,
                })
                .await?
                .image,
        )
    } else {
        None
    };
    let prompt = image
        .as_ref()
        .map(|image| {
            format!(
                "![{}]({})\n{}",
                image.original_name,
                image.file_path,
                text.trim()
            )
        })
        .unwrap_or_else(|| text.trim().into());
    let image_ids = image.map(|image| vec![image.id]);
    match target {
        Target::Session(id) => {
            let task = id.parse()?;
            let runs = client.list_task_runs(task).await?;
            let profile = backend_protocol::latest_run(&runs.runs)
                .and_then(|run| run.executor_label.as_ref())
                .and_then(|label| serde_json::from_str(label).ok());
            let body = SendTaskMessageRequest {
                executor_profile_id: profile,
                image_ids,
                ..SendTaskMessageRequest::auto(prompt)
            };
            if runs
                .runs
                .iter()
                .any(|run| matches!(run.status, backend_protocol::RunStatus::Running))
            {
                client.queue_task_message(task, &body).await?;
            } else {
                client.send_task_message(task, &body).await?;
            }
            Ok(id)
        }
        Target::NewSession(project) => {
            let project = match project {
                Some(id) => client.get_project(id.parse()?).await?,
                None => client.ensure_general_project().await?,
            };
            let profile = client.executor_profile().await?.profile;
            let response = client
                .start_execution_session(&StartExecutionSessionRequest {
                    execution_location: None,
                    prompt,
                    workspace_path: project.git_repo_path,
                    resume_session_id: None,
                    force_new_attempt: Some(false),
                    task_id: None,
                    create_task_id: None,
                    executor_profile_id: Some(profile),
                    image_ids,
                    use_worktree: project.is_general.then_some(false),
                    target_branch: None,
                    selected_skill_ids: Vec::new(),
                    context_refs: Vec::new(),
                })
                .await?;
            Ok(response.task_id.to_string())
        }
    }
}
