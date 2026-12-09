//! An agent's own record of a conversation, carried between this computer and
//! a cloud machine so a session's next turn can continue it on the other side.
//!
//! Each agent keeps the record as one JSON-lines file in a place derived from
//! the directory the session ran in, and writes that directory into the file.
//! Carrying it means writing it where the agent on the other side looks for
//! it, with the directory rewritten to the one the session runs in there.
//! Only agents installed in the cloud image can move their records.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    cli_manifest,
    executors::{BaseCodingAgent, claude, codex::codex_home},
};

#[derive(Debug, Error)]
pub enum SessionFileError {
    #[error("{0} conversations cannot move between machines")]
    Unsupported(BaseCodingAgent),
    #[error("The agent's record of this conversation was not found")]
    NotFound,
    #[error("Cannot locate the agent's home directory")]
    NoHome,
    #[error("Invalid conversation record name")]
    InvalidName,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// One conversation record, ready to be written on another machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionFile {
    pub agent: BaseCodingAgent,
    pub file_name: String,
    /// Codex files its records by date (`YYYY/MM/DD`); the others by directory.
    pub dated_dir: Option<String>,
    /// The forms of the directory the session ran in, as the agent wrote them.
    pub cwd: Vec<String>,
    pub content: String,
}

/// Where each agent keeps its records on this machine.
#[derive(Debug, Clone)]
pub struct Homes {
    pub claude_projects: Option<PathBuf>,
    pub codex_sessions: Option<PathBuf>,
    pub pi_sessions: Option<PathBuf>,
}

impl Homes {
    /// The homes the agents themselves use here, honoring their overrides.
    pub fn of_this_machine() -> Self {
        Self {
            claude_projects: claude::projects_dir(),
            codex_sessions: codex_home().map(|home| home.join("sessions")),
            pi_sessions: cli_manifest::resolve_home(&cli_manifest::PI)
                .map(|home| home.join("sessions")),
        }
    }
}

/// The directory name pi files a working directory's records under.
fn pi_dir_name(cwd: &Path) -> String {
    let path = cwd.to_string_lossy();
    let trimmed = path.trim_start_matches(['/', '\\']);
    format!("--{}--", trimmed.replace(['/', '\\', ':'], "-"))
}

fn cwd_forms(cwd: &Path) -> Vec<String> {
    let mut forms = vec![cwd.to_string_lossy().into_owned()];
    if let Ok(canonical) = std::fs::canonicalize(cwd) {
        forms.push(canonical.to_string_lossy().into_owned());
    }
    forms.sort();
    forms.dedup();
    forms
}

fn file_named(dir: &Path, matches: impl Fn(&str) -> bool) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(&matches)
        })
}

/// Reads the record of `session_id`, which ran in `cwd` on this machine.
pub fn export(
    homes: &Homes,
    agent: BaseCodingAgent,
    session_id: &str,
    cwd: &Path,
) -> Result<SessionFile, SessionFileError> {
    let (path, dated_dir) = match agent {
        BaseCodingAgent::ClaudeCode => {
            let projects = homes
                .claude_projects
                .as_ref()
                .ok_or(SessionFileError::NoHome)?;
            let path = claude::transcript_path_in(projects, cwd, session_id)
                .ok_or(SessionFileError::NotFound)?;
            (path, None)
        }
        BaseCodingAgent::Codex => {
            let sessions = homes
                .codex_sessions
                .as_ref()
                .ok_or(SessionFileError::NoHome)?;
            let path = find_codex_record(sessions, session_id).ok_or(SessionFileError::NotFound)?;
            let dated = path
                .parent()
                .and_then(|dir| dir.strip_prefix(sessions).ok())
                .map(|dir| dir.to_string_lossy().replace('\\', "/"));
            (path, dated)
        }
        BaseCodingAgent::Pi => {
            let sessions = homes.pi_sessions.as_ref().ok_or(SessionFileError::NoHome)?;
            let suffix = format!("_{session_id}.jsonl");
            let path = cwd_forms(cwd)
                .iter()
                .find_map(|form| {
                    file_named(&sessions.join(pi_dir_name(Path::new(form))), |n| {
                        n.ends_with(&suffix)
                    })
                })
                .ok_or(SessionFileError::NotFound)?;
            (path, None)
        }
        BaseCodingAgent::Hermes
        | BaseCodingAgent::Antigravity
        | BaseCodingAgent::Gemini
        | BaseCodingAgent::Grok => {
            return Err(SessionFileError::Unsupported(agent));
        }
    };
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(SessionFileError::InvalidName)?
        .to_string();
    Ok(SessionFile {
        agent,
        file_name,
        dated_dir,
        cwd: cwd_forms(cwd),
        content: std::fs::read_to_string(&path)?,
    })
}

fn find_codex_record(dir: &Path, session_id: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_codex_record(&path, session_id) {
                return Some(found);
            }
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| {
                name.starts_with("rollout-") && name.ends_with(&format!("-{session_id}.jsonl"))
            })
        {
            return Some(path);
        }
    }
    None
}

/// The JSON text of a string, without its quotes.
fn json_text(value: &str) -> String {
    let quoted = serde_json::to_string(value).unwrap_or_default();
    quoted[1..quoted.len() - 1].to_string()
}

/// Writes `file` where this machine's agent looks for it when the session
/// continues in `cwd`, and returns where that is.
pub fn import(homes: &Homes, file: &SessionFile, cwd: &Path) -> Result<PathBuf, SessionFileError> {
    let name = Path::new(&file.file_name);
    if name.components().count() != 1 || !file.file_name.ends_with(".jsonl") {
        return Err(SessionFileError::InvalidName);
    }
    let target = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let dir = match file.agent {
        BaseCodingAgent::ClaudeCode => homes
            .claude_projects
            .as_ref()
            .ok_or(SessionFileError::NoHome)?
            .join(claude::project_dir_name(&target)),
        BaseCodingAgent::Codex => {
            let dated = file.dated_dir.as_deref().unwrap_or("");
            if dated
                .split('/')
                .any(|part| part == ".." || part.contains('\\'))
            {
                return Err(SessionFileError::InvalidName);
            }
            homes
                .codex_sessions
                .as_ref()
                .ok_or(SessionFileError::NoHome)?
                .join(dated)
        }
        BaseCodingAgent::Pi => homes
            .pi_sessions
            .as_ref()
            .ok_or(SessionFileError::NoHome)?
            .join(pi_dir_name(&target)),
        agent => return Err(SessionFileError::Unsupported(agent)),
    };
    // Longest form first, through a placeholder, so one form inside another
    // (or inside the target) is never rewritten twice.
    let placeholder = "\u{1}chro-cwd\u{1}";
    let mut forms = file.cwd.clone();
    forms.sort_by_key(|form| std::cmp::Reverse(form.len()));
    let mut content = file.content.clone();
    for form in forms.iter().filter(|form| !form.is_empty()) {
        content = content.replace(&json_text(form), placeholder);
    }
    let content = content.replace(placeholder, &json_text(&target.to_string_lossy()));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(name);
    let staging = dir.join(format!(".{}.partial", file.file_name));
    std::fs::write(&staging, content)?;
    std::fs::rename(&staging, &path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn homes(root: &Path) -> Homes {
        Homes {
            claude_projects: Some(root.join("claude/projects")),
            codex_sessions: Some(root.join("codex/sessions")),
            pi_sessions: Some(root.join("pi/sessions")),
        }
    }

    fn line(cwd: &Path) -> String {
        let cwd = std::fs::canonicalize(cwd).unwrap();
        format!(
            "{}\n",
            serde_json::json!({"cwd": cwd, "file": cwd.join("src/main.rs"), "text": "hello"})
        )
    }

    /// Each agent's record written here comes out on the other side under the
    /// other directory, where the agent looks for it, pointing at that directory.
    #[test]
    fn records_move_to_where_the_agent_looks_with_the_directory_rewritten() {
        let here = tempfile::tempdir().unwrap();
        let there = tempfile::tempdir().unwrap();
        let (local_cwd, cloud_cwd) = (here.path().join("worktree"), there.path().join("repo"));
        std::fs::create_dir_all(&local_cwd).unwrap();
        std::fs::create_dir_all(&cloud_cwd).unwrap();
        let (local, cloud) = (homes(here.path()), homes(there.path()));
        let canonical_local = std::fs::canonicalize(&local_cwd).unwrap();
        let records = [
            (
                BaseCodingAgent::ClaudeCode,
                local
                    .claude_projects
                    .clone()
                    .unwrap()
                    .join(claude::project_dir_name(&local_cwd)),
                "s-claude.jsonl".to_string(),
            ),
            (
                BaseCodingAgent::Codex,
                local.codex_sessions.clone().unwrap().join("2026/11/29"),
                "rollout-2026-11-29T10-00-00-s-codex.jsonl".to_string(),
            ),
            (
                BaseCodingAgent::Pi,
                local
                    .pi_sessions
                    .clone()
                    .unwrap()
                    .join(pi_dir_name(&canonical_local)),
                "2026-11-29T10-00-00-000Z_s-pi.jsonl".to_string(),
            ),
        ];
        for (agent, dir, name) in records {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(&name), line(&local_cwd)).unwrap();
            let id = match agent {
                BaseCodingAgent::ClaudeCode => "s-claude",
                BaseCodingAgent::Codex => "s-codex",
                _ => "s-pi",
            };
            let file = export(&local, agent, id, &canonical_local).unwrap();
            let carried: SessionFile =
                serde_json::from_str(&serde_json::to_string(&file).unwrap()).unwrap();
            let written = import(&cloud, &carried, &cloud_cwd).unwrap();
            let back = export(&cloud, agent, id, &cloud_cwd).unwrap();
            assert_eq!(back.file_name, name, "{agent}");
            assert_eq!(written.file_name().unwrap().to_str(), Some(name.as_str()));
            let value: serde_json::Value = serde_json::from_str(back.content.trim()).unwrap();
            let cloud_canonical = std::fs::canonicalize(&cloud_cwd).unwrap();
            assert_eq!(value["cwd"], serde_json::json!(cloud_canonical), "{agent}");
            assert_eq!(
                value["file"],
                serde_json::json!(cloud_canonical.join("src/main.rs"))
            );
        }
    }

    #[test]
    fn local_only_agent_records_stay_where_they_are() {
        let here = tempfile::tempdir().unwrap();
        for agent in [
            BaseCodingAgent::Hermes,
            BaseCodingAgent::Antigravity,
            BaseCodingAgent::Gemini,
            BaseCodingAgent::Grok,
        ] {
            assert!(matches!(
                export(&homes(here.path()), agent, "x", here.path()),
                Err(SessionFileError::Unsupported(_))
            ));
        }
    }

    #[test]
    fn a_record_cannot_be_written_outside_the_agents_home() {
        let here = tempfile::tempdir().unwrap();
        let mut file = SessionFile {
            agent: BaseCodingAgent::Codex,
            file_name: "rollout-x.jsonl".into(),
            dated_dir: Some("../../escape".into()),
            cwd: vec![],
            content: String::new(),
        };
        assert!(import(&homes(here.path()), &file, here.path()).is_err());
        file.dated_dir = None;
        file.file_name = "../x.jsonl".into();
        assert!(import(&homes(here.path()), &file, here.path()).is_err());
    }
}
