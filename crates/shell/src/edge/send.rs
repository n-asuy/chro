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
    pngs: Vec<Vec<u8>>,
) -> Result<String> {
    let mut images = Vec::new();
    for bytes in pngs {
        images.push(
            client
                .upload_image(&ImageUploadMultipart {
                    file_name: "Screen capture.png".into(),
                    mime_type: Some("image/png".into()),
                    bytes,
                })
                .await?
                .image,
        );
    }
    let lines = server_contract::image_lines(
        images
            .iter()
            .map(|image| (image.original_name.as_str(), image.file_path.as_str())),
    );
    let prompt = [lines, Some(text.trim().into())]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    let image_ids =
        (!images.is_empty()).then(|| images.into_iter().map(|image| image.id).collect());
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
            let profile = client.executor_profile().await?.profile;
            start_new(
                client,
                project,
                profile,
                crate::drafts::PreparedPromptPayload {
                    prompt,
                    selected_skill_ids: Vec::new(),
                    context_refs: Vec::new(),
                },
                image_ids,
            )
            .await
        }
    }
}

pub(crate) async fn start_new(
    client: &Backend,
    project: Option<String>,
    profile: backend_protocol::ExecutorProfileId,
    prepared: crate::drafts::PreparedPromptPayload,
    image_ids: Option<Vec<uuid::Uuid>>,
) -> Result<String> {
    let project = match project {
        Some(id) => client.get_project(id.parse()?).await?,
        None => client.ensure_general_project().await?,
    };
    let response = client
        .start_execution_session(&StartExecutionSessionRequest {
            execution_location: None,
            prompt: prepared.prompt,
            workspace_path: project.git_repo_path,
            resume_session_id: None,
            force_new_attempt: Some(false),
            task_id: None,
            create_task_id: None,
            executor_profile_id: Some(profile),
            image_ids,
            use_worktree: project.is_general.then_some(false),
            target_branch: None,
            selected_skill_ids: prepared.selected_skill_ids,
            context_refs: prepared.context_refs,
        })
        .await?;
    Ok(response.task_id.to_string())
}
