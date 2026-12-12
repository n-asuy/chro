use std::path::{Path, PathBuf};

use anyhow::anyhow;
use filesystem::{
    FilesystemError, MediaEntry, WorkspaceBinaryFile, WorkspaceEntry, WorkspaceEntryDetail,
    WorkspaceFile,
};
use tokio::{fs, task::spawn_blocking};

use crate::{LocalRuntime, RuntimeError};

pub async fn canonicalize_path(path: &str) -> Result<PathBuf, RuntimeError> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(RuntimeError::BadRequest("path must not be empty"));
    }

    // A `~/...` directory (e.g. picked or typed when adding a project) must be
    // expanded to the user's home before it can be stat'd; `fs::canonicalize`
    // does not do this on its own.
    let expanded = filesystem::expand_home_tilde(trimmed);
    let trimmed = expanded.as_deref().unwrap_or(trimmed);

    let path_buf = PathBuf::from(trimmed);
    let metadata = fs::metadata(&path_buf)
        .await
        .map_err(|_| RuntimeError::BadRequest("path does not exist"))?;

    if !metadata.is_dir() {
        return Err(RuntimeError::BadRequest("path must be a directory"));
    }

    Ok(fs::canonicalize(&path_buf).await.unwrap_or(path_buf))
}

/// Service for file operations within a project directory.
/// The project path is provided explicitly rather than from config.
pub struct ProjectFileService<'a> {
    runtime: &'a LocalRuntime,
    project_path: PathBuf,
}

impl<'a> ProjectFileService<'a> {
    pub fn new(runtime: &'a LocalRuntime, project_path: PathBuf) -> Self {
        Self {
            runtime,
            project_path,
        }
    }

    fn project_root(&self) -> &PathBuf {
        &self.project_path
    }

    /// Refuses a write into a checkout that a cloud turn holds.
    fn writable(&self, relative_path: &str) -> Result<(), RuntimeError> {
        if self
            .runtime
            .held_by_cloud_turn(&self.project_path.join(relative_path))
        {
            return Err(RuntimeError::BadRequest(
                "This session's files are with its cloud turn. Edit them when the turn ends.",
            ));
        }
        Ok(())
    }

    async fn run_blocking<T, F>(&self, job: F) -> Result<T, RuntimeError>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, FilesystemError> + Send + 'static,
    {
        spawn_blocking(job)
            .await
            .map_err(|err| RuntimeError::Other(anyhow!(err)))?
            .map_err(RuntimeError::from)
    }

    pub async fn list_entries(
        &self,
        relative_path: Option<&str>,
        detail: WorkspaceEntryDetail,
    ) -> Result<Vec<WorkspaceEntry>, RuntimeError> {
        let project_path = self.project_root().clone();
        let include_hidden = self.runtime.config().read().await.show_hidden_entries;
        let relative = relative_path.map(|value| value.to_string());
        let fs_service = self.runtime.filesystem().clone();
        self.run_blocking(move || {
            fs_service.list_workspace_entries_with_detail(
                &project_path,
                relative.as_deref(),
                include_hidden,
                detail,
            )
        })
        .await
    }

    /// List entries recursively, returning the entire tree structure in one call.
    pub async fn list_entries_recursive(
        &self,
        relative_path: Option<&str>,
        detail: WorkspaceEntryDetail,
    ) -> Result<Vec<WorkspaceEntry>, RuntimeError> {
        let project_path = self.project_root().clone();
        let include_hidden = self.runtime.config().read().await.show_hidden_entries;
        let relative = relative_path.map(|value| value.to_string());
        let fs_service = self.runtime.filesystem().clone();
        self.run_blocking(move || {
            fs_service.list_workspace_entries_recursive_with_detail(
                &project_path,
                relative.as_deref(),
                include_hidden,
                detail,
            )
        })
        .await
    }

    /// List renderable media (images, video) under the project root for the
    /// gallery, gitignore-aware and newest-first. The boolean reports whether
    /// the result was capped at `limit`.
    pub async fn list_media(&self, limit: usize) -> Result<(Vec<MediaEntry>, bool), RuntimeError> {
        let project_path = self.project_root().clone();
        let fs_service = self.runtime.filesystem().clone();
        self.run_blocking(move || fs_service.list_workspace_media(&project_path, limit))
            .await
    }

    pub async fn read_file(&self, relative_path: &str) -> Result<WorkspaceFile, RuntimeError> {
        let project_path = self.project_root().clone();
        let fs_service = self.runtime.filesystem().clone();
        let relative = relative_path.to_string();
        self.run_blocking(move || fs_service.read_workspace_file(&project_path, &relative))
            .await
    }

    /// Contained asset routes deliberately hide both missing paths and containment
    /// denials. Keep explicit bearer-only absolute reads on their separate reader.
    pub async fn read_binary_file(
        &self,
        relative_path: &str,
    ) -> Result<WorkspaceBinaryFile, RuntimeError> {
        let project_path = self.project_root().clone();
        let fs_service = self.runtime.filesystem().clone();
        let relative = relative_path.to_string();
        self.run_blocking(move || fs_service.read_workspace_binary_file(&project_path, &relative))
            .await
            .map_err(|error| match error {
                RuntimeError::Filesystem(
                    FilesystemError::InvalidRelativePath
                    | FilesystemError::OutsideWorkspace
                    | FilesystemError::NotFound
                    | FilesystemError::NotFile,
                ) => RuntimeError::NotFound("asset not found"),
                RuntimeError::Filesystem(FilesystemError::Io(ref io))
                    if io.kind() == std::io::ErrorKind::NotFound =>
                {
                    RuntimeError::NotFound("asset not found")
                }
                error => error,
            })
    }

    /// Read a text file under an explicit root other than this service's own
    /// project root. Used when a resolved path matched a *secondary* candidate
    /// (e.g. the project main checkout while this service is scoped to a
    /// task-run worktree): the file must be read from the checkout it names, not
    /// re-joined under this service's root. Containment is enforced against the
    /// given `root` by the workspace reader.
    pub async fn read_file_in(
        &self,
        root: &Path,
        relative_path: &str,
    ) -> Result<WorkspaceFile, RuntimeError> {
        let root = root.to_path_buf();
        let fs_service = self.runtime.filesystem().clone();
        let relative = relative_path.to_string();
        self.run_blocking(move || fs_service.read_workspace_file(&root, &relative))
            .await
    }

    /// Binary counterpart to [`read_file_in`].
    pub async fn read_binary_file_in(
        &self,
        root: &Path,
        relative_path: &str,
    ) -> Result<WorkspaceBinaryFile, RuntimeError> {
        let root = root.to_path_buf();
        let fs_service = self.runtime.filesystem().clone();
        let relative = relative_path.to_string();
        self.run_blocking(move || fs_service.read_workspace_binary_file(&root, &relative))
            .await
    }

    /// Read a text file at an arbitrary absolute path outside the workspace.
    ///
    /// Used by read endpoints to serve files an agent referenced by absolute
    /// path (e.g. `/tmp/...`). The caller resolves containment beforehand.
    pub async fn read_file_absolute(&self, path: PathBuf) -> Result<WorkspaceFile, RuntimeError> {
        let fs_service = self.runtime.filesystem().clone();
        self.run_blocking(move || fs_service.read_absolute_file(&path))
            .await
    }

    /// Read a binary file at an arbitrary absolute path outside the workspace.
    /// The binary counterpart to [`read_file_absolute`].
    pub async fn read_binary_file_absolute(
        &self,
        path: PathBuf,
    ) -> Result<WorkspaceBinaryFile, RuntimeError> {
        let fs_service = self.runtime.filesystem().clone();
        self.run_blocking(move || fs_service.read_absolute_binary_file(&path))
            .await
    }

    pub async fn edit_file(
        &self,
        relative_path: &str,
        expected_revision: &str,
        edit: impl FnOnce(&str) -> Result<String, FilesystemError> + Send + 'static,
    ) -> Result<WorkspaceFile, RuntimeError> {
        self.writable(relative_path)?;
        let root = self.project_root().clone();
        let service = self.runtime.filesystem().clone();
        let relative = relative_path.to_owned();
        let expected = expected_revision.to_owned();
        self.run_blocking(move || service.edit_workspace_file(root, &relative, &expected, edit))
            .await
    }

    pub async fn write_file_with_revision(
        &self,
        relative_path: &str,
        content: &str,
        expected_revision: Option<&str>,
    ) -> Result<WorkspaceFile, RuntimeError> {
        self.writable(relative_path)?;
        let project_path = self.project_root().clone();
        let fs_service = self.runtime.filesystem().clone();
        let relative = relative_path.to_string();
        let body = content.to_string();
        let expected = expected_revision.map(str::to_owned);
        self.run_blocking(move || {
            fs_service.write_workspace_file_with_revision(
                &project_path,
                &relative,
                &body,
                expected.as_deref(),
            )
        })
        .await
    }

    pub async fn write_binary_file(
        &self,
        relative_path: &str,
        data: Vec<u8>,
    ) -> Result<WorkspaceBinaryFile, RuntimeError> {
        self.writable(relative_path)?;
        let project_path = self.project_root().clone();
        let fs_service = self.runtime.filesystem().clone();
        let relative = relative_path.to_string();
        self.run_blocking(move || {
            fs_service.write_workspace_binary_file(&project_path, &relative, &data)
        })
        .await
    }

    pub async fn delete_entry(&self, relative_path: &str) -> Result<String, RuntimeError> {
        self.writable(relative_path)?;
        let project_path = self.project_root().clone();
        let fs_service = self.runtime.filesystem().clone();
        let relative = relative_path.to_string();
        self.run_blocking(move || fs_service.delete_workspace_file(&project_path, &relative))
            .await
    }

    pub async fn create_directory(
        &self,
        relative_path: &str,
    ) -> Result<WorkspaceEntry, RuntimeError> {
        self.writable(relative_path)?;
        let project_path = self.project_root().clone();
        let fs_service = self.runtime.filesystem().clone();
        let relative = relative_path.to_string();
        self.run_blocking(move || fs_service.create_workspace_directory(&project_path, &relative))
            .await
    }

    pub async fn rename_entry(
        &self,
        old_relative_path: &str,
        new_relative_path: &str,
    ) -> Result<String, RuntimeError> {
        self.writable(old_relative_path)?;
        self.writable(new_relative_path)?;
        let project_path = self.project_root().clone();
        let fs_service = self.runtime.filesystem().clone();
        let old_path = old_relative_path.to_string();
        let new_path = new_relative_path.to_string();
        self.run_blocking(move || {
            fs_service.rename_workspace_entry(&project_path, &old_path, &new_path)
        })
        .await
    }

    pub async fn copy_entry(
        &self,
        source_relative_path: &str,
        dest_relative_path: &str,
    ) -> Result<WorkspaceEntry, RuntimeError> {
        self.writable(dest_relative_path)?;
        let project_path = self.project_root().clone();
        let fs_service = self.runtime.filesystem().clone();
        let source_path = source_relative_path.to_string();
        let dest_path = dest_relative_path.to_string();
        self.run_blocking(move || {
            fs_service.copy_workspace_entry(&project_path, &source_path, &dest_path)
        })
        .await
    }
}
