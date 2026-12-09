use ui_core::host::{FileOperation, FileResult, Interaction, PickedFile};

use super::backend::Backend;
use uuid::Uuid;

use crate::files_state::validate_canonical_workspace_relative_path;

use super::{
    ExternalImportFile, SharedApiState, WorkspaceFileOperation, WorkspaceFileOperationProgress,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ExternalImportPlanEntry {
    pub(super) file: PickedFile,
    pub(super) dest_relative_path: String,
    pub(super) is_directory: bool,
}

/// Every file and folder under the dropped `roots`, parents first and
/// children by name, with the failures met on the way. Folders are listed
/// through the host.
pub(super) async fn build_external_import_plan(
    interaction: &dyn Interaction,
    roots: &[ExternalImportFile],
) -> (Vec<ExternalImportPlanEntry>, Vec<String>) {
    let mut stack = roots
        .iter()
        .rev()
        .map(|root| (root.file.clone(), root.dest_relative_path.clone()))
        .collect::<Vec<_>>();
    let mut plan = Vec::new();
    let mut failures = Vec::new();
    while let Some((entry, dest_relative_path)) = stack.pop() {
        plan.push(ExternalImportPlanEntry {
            file: entry.file.clone(),
            dest_relative_path: dest_relative_path.clone(),
            is_directory: entry.directory,
        });
        if !entry.directory {
            continue;
        }
        let mut children = match interaction
            .file(FileOperation::List {
                token: entry.file.token,
            })
            .await
        {
            Ok(FileResult::Entries(children)) => children,
            Ok(_) => {
                failures.push(format!("{}: not a folder", entry.file.name));
                continue;
            }
            Err(error) => {
                failures.push(format!("{}: {error}", entry.file.name));
                continue;
            }
        };
        children.sort_by(|a, b| a.file.name.cmp(&b.file.name));
        for child in children.into_iter().rev() {
            let dest =
                crate::files_state::join_relative_path(&dest_relative_path, &child.file.name);
            stack.push((child, dest));
        }
    }
    (plan, failures)
}

/// The bytes of a granted file.
async fn read_granted(interaction: &dyn Interaction, file: &PickedFile) -> anyhow::Result<Vec<u8>> {
    match interaction
        .file(FileOperation::Read { token: file.token })
        .await?
    {
        FileResult::Bytes(bytes) => Ok(bytes),
        _ => anyhow::bail!("{}: not a file", file.name),
    }
}

pub(super) async fn run_workspace_file_operation(
    client: &Backend,
    interaction: &dyn Interaction,
    operation: &WorkspaceFileOperation,
    progress_target: Option<(&SharedApiState, Uuid)>,
) -> Result<Option<String>, String> {
    validate_workspace_file_operation(operation)?;
    let result = match operation {
        WorkspaceFileOperation::CreateFile {
            project_id,
            relative_path,
            content,
        } => client
            .write_project_file(
                *project_id,
                &backend_protocol::WriteProjectFileRequest {
                    relative_path: relative_path.clone(),
                    content: content.clone(),
                    expected_revision: None,
                },
            )
            .await
            .map(|_| None),
        WorkspaceFileOperation::SaveFile {
            scope,
            workspace_root,
            relative_path,
            content,
            expected_revision,
            ..
        } => {
            let mut request = backend_protocol::WriteProjectFileRequest {
                relative_path: relative_path.clone(),
                content: content.clone(),
                expected_revision: expected_revision.clone(),
            };
            let file = if let Some(root) = workspace_root {
                request.relative_path = std::path::Path::new(relative_path)
                    .strip_prefix(root)
                    .map_err(|error| error.to_string())?
                    .to_string_lossy()
                    .into_owned();
                client.write_attached_workspace_file(root, &request).await
            } else {
                client.write_workspace_file(*scope, &request).await
            };
            file.map(|file| file.file.revision.or(file.file.modified_at))
        }
        WorkspaceFileOperation::WriteBinaryFile {
            project_id,
            relative_path,
            bytes,
        } => client
            .upload_project_binary_file(
                *project_id,
                &backend_protocol::WriteBinaryFileMultipart {
                    relative_path: relative_path.clone(),
                    file: bytes.clone(),
                },
            )
            .await
            .map(|_| None),
        WorkspaceFileOperation::CreateDirectory {
            project_id,
            relative_path,
        } => client
            .create_project_directory(
                *project_id,
                &backend_protocol::CreateDirectoryRequest {
                    relative_path: relative_path.clone(),
                },
            )
            .await
            .map(|_| None),
        WorkspaceFileOperation::Rename {
            project_id,
            old_relative_path,
            new_relative_path,
        } => client
            .rename_project_entry(
                *project_id,
                &backend_protocol::RenameEntryRequest {
                    old_relative_path: old_relative_path.clone(),
                    new_relative_path: new_relative_path.clone(),
                },
            )
            .await
            .map(|_| None),
        WorkspaceFileOperation::Copy {
            project_id,
            source_relative_path,
            dest_relative_path,
        } => client
            .copy_project_entry(
                *project_id,
                &backend_protocol::CopyEntryRequest {
                    source_relative_path: source_relative_path.clone(),
                    dest_relative_path: dest_relative_path.clone(),
                },
            )
            .await
            .map(|_| None),
        WorkspaceFileOperation::Delete {
            project_id,
            relative_path,
        } => client
            .delete_project_file(*project_id, relative_path.clone())
            .await
            .map(|_| None),
        WorkspaceFileOperation::ImportExternalFiles { project_id, files } => {
            let (plan, mut failures) = build_external_import_plan(interaction, files).await;
            if let Some((api, request_id)) = progress_target {
                api.publish_workspace_file_operation_progress(
                    request_id,
                    WorkspaceFileOperationProgress {
                        completed: 0,
                        total: plan.len(),
                        current: plan.first().map(|entry| entry.dest_relative_path.clone()),
                    },
                );
            }
            for (index, entry) in plan.iter().enumerate() {
                let result = async {
                    if entry.is_directory {
                        client
                            .create_project_directory(
                                *project_id,
                                &backend_protocol::CreateDirectoryRequest {
                                    relative_path: entry.dest_relative_path.clone(),
                                },
                            )
                            .await?;
                    } else {
                        let bytes = read_granted(interaction, &entry.file).await?;
                        if crate::files_state::external_file_is_text(
                            std::path::Path::new(&entry.file.name),
                            &bytes,
                        ) {
                            client
                                .write_project_file(
                                    *project_id,
                                    &backend_protocol::WriteProjectFileRequest {
                                        relative_path: entry.dest_relative_path.clone(),
                                        content: String::from_utf8_lossy(&bytes).into_owned(),
                                        expected_revision: None,
                                    },
                                )
                                .await?;
                        } else {
                            client
                                .upload_project_binary_file(
                                    *project_id,
                                    &backend_protocol::WriteBinaryFileMultipart {
                                        relative_path: entry.dest_relative_path.clone(),
                                        file: bytes,
                                    },
                                )
                                .await?;
                        }
                    }
                    Ok::<(), anyhow::Error>(())
                }
                .await;
                if let Err(error) = result {
                    failures.push(format!("{}: {error}", entry.file.name));
                }
                if let Some((api, request_id)) = progress_target {
                    api.publish_workspace_file_operation_progress(
                        request_id,
                        WorkspaceFileOperationProgress {
                            completed: index + 1,
                            total: plan.len(),
                            current: plan
                                .get(index + 1)
                                .map(|entry| entry.dest_relative_path.clone()),
                        },
                    );
                }
            }
            // The grants end with the import.
            for entry in &plan {
                let _ = interaction
                    .file(FileOperation::Release {
                        token: entry.file.token,
                    })
                    .await;
            }
            if failures.is_empty() {
                Ok(None)
            } else {
                Err(anyhow::anyhow!(failures.join("; ")))
            }
        }
        WorkspaceFileOperation::Reveal {
            scope,
            relative_path,
        } => client
            .reveal_workspace_file(*scope, relative_path.clone())
            .await
            .map(|_| None),
        WorkspaceFileOperation::ResolveRunAbsolutePath {
            run_id,
            relative_path,
        } => client
            .resolve_run_absolute_path(*run_id, relative_path.clone())
            .await
            .map(Some),
    };
    result.map_err(|error| error.to_string())
}

pub(super) fn validate_workspace_file_operation(
    operation: &WorkspaceFileOperation,
) -> Result<(), String> {
    let validate =
        |path: &str| validate_canonical_workspace_relative_path(path).map_err(str::to_owned);
    match operation {
        WorkspaceFileOperation::CreateFile { relative_path, .. }
        | WorkspaceFileOperation::WriteBinaryFile { relative_path, .. }
        | WorkspaceFileOperation::CreateDirectory { relative_path, .. }
        | WorkspaceFileOperation::Delete { relative_path, .. }
        | WorkspaceFileOperation::ResolveRunAbsolutePath { relative_path, .. } => {
            validate(relative_path)
        }
        WorkspaceFileOperation::Reveal { relative_path, .. } => {
            if relative_path.is_empty() || std::path::Path::new(relative_path).is_absolute() {
                Ok(())
            } else {
                validate(relative_path)
            }
        }
        WorkspaceFileOperation::SaveFile {
            relative_path,
            workspace_root,
            scope,
            ..
        } => {
            if let Some(root) = workspace_root {
                crate::files_state::FileResourceKey::attached(*scope, root, relative_path)
                    .map(|_| ())
                    .ok_or_else(|| "Workspace path must stay within the attached root".into())
            } else {
                validate(relative_path)
            }
        }
        WorkspaceFileOperation::Rename {
            old_relative_path,
            new_relative_path,
            ..
        } => {
            validate(old_relative_path)?;
            validate(new_relative_path)
        }
        WorkspaceFileOperation::Copy {
            source_relative_path,
            dest_relative_path,
            ..
        } => {
            validate(source_relative_path)?;
            validate(dest_relative_path)
        }
        WorkspaceFileOperation::ImportExternalFiles { files, .. } => files
            .iter()
            .try_for_each(|file| validate(&file.dest_relative_path)),
    }
}
