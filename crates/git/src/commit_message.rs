//! Bounded, staged-only context for a commit-message proposal.
use std::{io::Read, path::Path};

use crate::{cli::GitCli, GitService, GitServiceError};

#[derive(Debug, Clone)]
pub struct CommitMessageContext {
    pub branch: Option<String>,
    pub files: String,
    pub patch: String,
    pub recent_messages: Vec<String>,
    pub instructions: String,
}

fn truncate(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let mut head: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        head.push_str("\n[truncated]");
    }
    head
}

impl GitService {
    pub fn commit_message_context(
        &self,
        path: &Path,
    ) -> Result<CommitMessageContext, GitServiceError> {
        let cli = GitCli::new();
        let files = cli.git(
            path,
            [
                "-c",
                "core.quotePath=false",
                "diff",
                "--cached",
                "--name-status",
            ],
        )?;
        if files.trim().is_empty() {
            return Err(GitServiceError::NoStagedChanges);
        }
        let patch = cli.git(
            path,
            [
                "-c",
                "core.quotePath=false",
                "diff",
                "--cached",
                "--patch",
                "--minimal",
                "--no-color",
                "--no-ext-diff",
            ],
        )?;
        let branch = cli
            .git(path, ["symbolic-ref", "--quiet", "--short", "HEAD"])
            .ok()
            .map(|s| s.trim().to_owned());
        let recent_messages = cli
            .git(path, ["log", "-5", "--format=%B%x00", "HEAD"])
            .unwrap_or_default()
            .split('\0')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate(s, 4000))
            .collect();
        let mut instructions = String::new();
        for name in ["AGENTS.md", ".github/AGENTS.md"] {
            match std::fs::File::open(path.join(name)) {
                Ok(file) => {
                    let mut bytes = Vec::new();
                    file.take(16_004).read_to_end(&mut bytes)?;
                    instructions = truncate(&String::from_utf8_lossy(&bytes), 4000);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(CommitMessageContext {
            branch,
            files: truncate(&files, 6000),
            patch: truncate(&patch, 20_000),
            recent_messages,
            instructions,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn git(path: &Path, args: &[&str]) {
        assert!(process::std_command("git")
            .current_dir(path)
            .args(args)
            .output()
            .unwrap()
            .status
            .success());
    }
    #[test]
    fn staged_context_handles_unborn_large_unicode_diff_and_rules() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        git(path, &["init", "-q", "-b", "main"]);
        assert!(matches!(
            GitService::new().commit_message_context(path),
            Err(GitServiceError::NoStagedChanges)
        ));
        std::fs::write(path.join("日本語.txt"), "あ".repeat(30_000)).unwrap();
        std::fs::write(path.join("AGENTS.md"), "い".repeat(5000)).unwrap();
        git(path, &["add", "日本語.txt"]);
        let context = GitService::new().commit_message_context(path).unwrap();
        assert_eq!(context.branch.as_deref(), Some("main"));
        assert!(context.files.contains("日本語.txt"));
        assert!(context.patch.ends_with("[truncated]"));
        assert_eq!(
            context.patch.chars().count(),
            20_000 + "\n[truncated]".len()
        );
        assert!(context.recent_messages.is_empty());
        assert_eq!(
            context.instructions.chars().count(),
            4000 + "\n[truncated]".len()
        );
        git(
            path,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                "feat: 日本語の追加",
            ],
        );
        git(path, &["checkout", "--detach", "-q"]);
        std::fs::write(path.join("日本語.txt"), "next").unwrap();
        git(path, &["add", "."]);
        let context = GitService::new().commit_message_context(path).unwrap();
        assert_eq!(context.branch, None);
        assert_eq!(context.recent_messages, ["feat: 日本語の追加"]);
    }
    #[test]
    fn file_list_truncation_counts_characters() {
        assert_eq!(
            truncate(&"あ".repeat(6001), 6000),
            format!("{}\n[truncated]", "あ".repeat(6000))
        );
    }
}
