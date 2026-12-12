//! One-shot, tool-free commit-message proposals. No repository is exposed to the process.
use crate::{
    command::CommandParts,
    env::EnvPolicy,
    executors::ExecutorError,
    spawn::{StdioPlan, spawn_agent},
};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
const TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) async fn generate(
    command: CommandParts,
    env: EnvPolicy,
    request: &str,
) -> Result<Option<String>, ExecutorError> {
    tokio::time::timeout(TIMEOUT, generate_inner(command, env, request))
        .await
        .map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "commit-message process timed out",
            )
        })?
}

/// Remove presentation and attribution while preserving a useful commit body.
pub fn sanitize(reply: &str) -> Option<String> {
    // When a model fences its answer, prose outside that block is presentation.
    let fenced = reply
        .lines()
        .position(|line| line.trim().starts_with("```"));
    let selected = if let Some(start) = fenced {
        reply
            .lines()
            .skip(start + 1)
            .take_while(|line| !line.trim().starts_with("```"))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        reply.trim().to_string()
    };
    let mut selected = selected.trim();
    for (open, close) in [("\"", "\""), ("「", "」"), ("“", "”")] {
        if let Some(inner) = selected
            .strip_prefix(open)
            .and_then(|s| s.strip_suffix(close))
        {
            selected = inner.trim();
        }
    }
    let mut lines = Vec::new();
    let mut started = false;
    for line in selected.lines().map(str::trim) {
        if line.starts_with("```") {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if !started
            && (line.is_empty()
                || lower.starts_with("here is ")
                || lower.starts_with("here's ")
                || lower.starts_with("sure,")
                || lower.starts_with("suggested commit message:")
                || lower.starts_with("以下")
                || lower.starts_with("コミットメッセージを"))
        {
            continue;
        }
        // Git trailers are machine metadata, never part of the proposal.
        if line.split_once(':').is_some_and(|(key, _)| {
            !key.is_empty()
                && key.contains('-')
                && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        }) {
            continue;
        }
        let mut clean = line.to_owned();
        if !started {
            loop {
                let previous = clean.clone();
                clean = clean
                    .trim()
                    .trim_start_matches('#')
                    .trim()
                    .trim_end_matches(['.', '。'])
                    .trim()
                    .to_string();
                for label in [
                    "commit message",
                    "commit subject",
                    "subject",
                    "コミットメッセージ",
                    "タイトル",
                ] {
                    if clean
                        .get(..label.len())
                        .is_some_and(|s| s.eq_ignore_ascii_case(label))
                        && let Some(rest) =
                            clean[label.len()..].trim_start().strip_prefix([':', '：'])
                    {
                        clean = rest.trim().to_string();
                    }
                }
                for (open, close) in [
                    ("\"", "\""),
                    ("'", "'"),
                    ("`", "`"),
                    ("**", "**"),
                    ("“", "”"),
                    ("「", "」"),
                ] {
                    if let Some(inner) =
                        clean.strip_prefix(open).and_then(|s| s.strip_suffix(close))
                    {
                        clean = inner.trim().to_string();
                    }
                }
                if previous == clean {
                    break;
                }
            }
            if clean.is_empty() {
                continue;
            }
            clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
            started = true;
        }
        lines.push(clean);
    }
    let subject = lines.first()?.clone();
    let body = lines[1..].join("\n");
    let body = body.trim();
    Some(if body.is_empty() {
        subject
    } else {
        format!("{subject}\n\n{body}")
    })
}
async fn generate_inner(
    command: CommandParts,
    env: EnvPolicy,
    request: &str,
) -> Result<Option<String>, ExecutorError> {
    if request.trim().is_empty() {
        return Ok(None);
    }

    let mut child = spawn_agent(
        command,
        Some(&std::env::temp_dir()),
        env,
        StdioPlan::piped(),
    )
    .await?;
    let mut stdin = child
        .inner()
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("commit-message process missing stdin"))?;
    stdin.write_all(request.as_bytes()).await?;
    // Closing the pipe is what tells the CLI the prompt is complete.
    drop(stdin);

    // Dropping the wait on timeout drops the child, which kills it.
    let output = child.wait_with_output().await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let reason: String = stderr.trim().chars().take(300).collect();
        return Err(std::io::Error::other(format!(
            "commit-message process exited with {}: {reason}",
            output.status
        ))
        .into());
    }
    Ok(sanitize(&String::from_utf8_lossy(&output.stdout)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn removes_fences_preamble_labels_quotes_and_trailers() {
        assert_eq!(
            sanitize(
                "Here is the commit message:\n```text\nCommit message: \"feat: Add login\".\n\nCo-authored-by: Bot <bot@example.com>\nSigned-off-by: Bot\n```"
            ),
            Some("feat: Add login".into())
        );
        assert_eq!(
            sanitize("コミットメッセージ：「認証を修正」。"),
            Some("認証を修正".into())
        );
    }
    #[test]
    fn fenced_message_excludes_surrounding_explanation_and_multiline_quotes() {
        assert_eq!(
            sanitize(
                "Based on these changes, I suggest:\n```\nfix: Repair login.\n\nRetry expired tokens.\n```\nThis follows the repository style."
            ),
            Some("fix: Repair login\n\nRetry expired tokens.".into())
        );
        assert_eq!(
            sanitize("\"fix: Repair login.\n\nRetry expired tokens.\""),
            Some("fix: Repair login\n\nRetry expired tokens.".into())
        );
    }
    #[test]
    fn preserves_body_and_languages() {
        assert_eq!(sanitize("fix: Handle expired tokens.\n\nRefresh before retrying.\nKeep the existing session.\n\nCo-authored-by: Bot"), Some("fix: Handle expired tokens\n\nRefresh before retrying.\nKeep the existing session.".into()));
        assert_eq!(
            sanitize("日本語の認証処理を修正。\n\n期限切れ時に再認証する。"),
            Some("日本語の認証処理を修正\n\n期限切れ時に再認証する。".into())
        );
        assert_eq!(sanitize("```\nCommit message:\n```"), None);
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn pipes_prompt_and_reports_failure() {
        let shell = |s: &str| CommandParts::new("/bin/sh".into(), vec!["-c".into(), s.into()]);
        assert_eq!(
            generate(
                shell("grep -q staged && printf 'Commit message: Fix tests.'"),
                EnvPolicy::helper(),
                "staged patch"
            )
            .await
            .unwrap(),
            Some("Fix tests".into())
        );
        assert!(
            generate(
                shell("cat >/dev/null; exit 3"),
                EnvPolicy::helper(),
                "staged"
            )
            .await
            .is_err()
        );
    }
}
