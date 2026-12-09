//! The one way cloud code runs git: no shell, no prompts, no hooks, no
//! credential helpers, and no repository or index inherited from the caller.
use anyhow::{bail, Result};
use std::path::Path;
use std::process::Output;

/// Runs git in `repo` with `env` added, and returns the raw output whatever
/// the exit code; callers that tolerate a failure decide from it.
pub async fn git_output(repo: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<Output> {
    git_input(repo, args, env, None).await
}

/// `git_output` with `input` on git's standard input.
pub async fn git_input(
    repo: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    input: Option<&[u8]>,
) -> Result<Output> {
    let mut command = process::tokio_command("git");
    command
        .arg("-c")
        .arg("credential.helper=")
        .arg("-c")
        .arg("core.hooksPath=/dev/null")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .kill_on_drop(true);
    for (key, value) in env {
        command.env(key, value);
    }
    let Some(input) = input else {
        return Ok(command.output().await?);
    };
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command.spawn()?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let input = input.to_vec();
    let feed = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        let _ = stdin.write_all(&input).await;
        let _ = stdin.shutdown().await;
    });
    let output = child.wait_with_output().await?;
    let _ = feed.await;
    Ok(output)
}

/// Runs git and returns its trimmed standard output, failing on a non-zero
/// exit with git's own message.
pub async fn git_env(repo: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<String> {
    let output = git_output(repo, args, env).await?;
    if !output.status.success() {
        bail!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub async fn git(repo: &Path, args: &[&str]) -> Result<String> {
    git_env(repo, args, &[]).await
}
