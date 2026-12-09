//! Last-good catalogs live beside the runtime database in the app data dir.
use executors::{cli_manifest, command::CommandBuilder};
use server_contract::model_catalog::{
    bundled_models, parse_codex_page, parse_grok_models, AgentModelOption,
};
use server_contract::BaseCodingAgent;
use std::path::Path;

fn valid(models: &[AgentModelOption], agent: BaseCodingAgent) -> bool {
    !models.is_empty()
        && models
            .iter()
            .all(|m| m.executor == agent && !m.value.is_empty() && !m.label.is_empty())
}

pub(super) fn load(dir: &Path, agent: BaseCodingAgent) -> Vec<AgentModelOption> {
    std::fs::read(dir.join(format!("models-{agent:?}.json")))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<AgentModelOption>>(&bytes).ok())
        .filter(|models| valid(models, agent))
        .unwrap_or_else(|| {
            bundled_models()
                .into_iter()
                .filter(|m| m.executor == agent)
                .collect()
        })
}

fn save(dir: &Path, agent: BaseCodingAgent, models: &[AgentModelOption]) -> std::io::Result<()> {
    use std::io::Write;
    if !valid(models, agent) {
        return Err(std::io::Error::other("invalid model catalog"));
    }
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("models-{agent:?}.json"));
    let temporary = dir.join(format!(".models-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        if let Ok(metadata) = std::fs::metadata(&path) {
            file.set_permissions(metadata.permissions())?;
        }
        file.write_all(&serde_json::to_vec(models)?)?;
        file.sync_all()?;
        std::fs::rename(&temporary, &path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

async fn query(agent: BaseCodingAgent) -> Result<Vec<AgentModelOption>, String> {
    match agent {
        BaseCodingAgent::Codex => {
            let pages = executors::executors::codex::list_model_pages()
                .await
                .map_err(|e| e.to_string())?;
            let mut models = Vec::new();
            for page in pages {
                models.extend(parse_codex_page(page)?.0);
            }
            models.sort_by_key(|m| m.priority.unwrap_or(i64::MAX));
            Ok(models)
        }
        BaseCodingAgent::Grok => {
            // Do not launch a helper that could initiate login. API keys and
            // the CLI's credential store are the supported auth sources.
            let has_key = ["XAI_API_KEY", "GROK_CODE_XAI_API_KEY"]
                .iter()
                .any(|key| std::env::var(key).is_ok_and(|v| !v.trim().is_empty()));
            let has_auth = executors::executors::grok::grok_home()
                .is_some_and(|p| p.join("auth.json").is_file());
            if !has_key && !has_auth {
                return Err("Grok is not authenticated".into());
            }
            let invocation = CommandBuilder::for_manifest(&cli_manifest::GROK)
                .extend_params(["models"])
                .build_initial()
                .map_err(|e| e.to_string())?
                .into_resolved()
                .await
                .map_err(|e| e.to_string())?;
            let output = process::tokio_command(invocation.program)
                .args(invocation.args)
                .env("NO_COLOR", "1")
                .env("TERM", "dumb")
                .kill_on_drop(true)
                .stdin(std::process::Stdio::null())
                .output()
                .await
                .map_err(|e| e.to_string())?;
            if !output.status.success() {
                return Err("grok models failed".into());
            }
            parse_grok_models(&String::from_utf8_lossy(&output.stdout))
        }
        _ => Err("catalog is CLI alias based".into()),
    }
}

pub(super) async fn refresh(dir: &Path, agent: BaseCodingAgent) -> Vec<AgentModelOption> {
    let result = tokio::time::timeout(std::time::Duration::from_secs(20), query(agent))
        .await
        .map_err(|_| "model query timeout".to_string())
        .and_then(|result| result);
    finish_refresh(dir, agent, result)
}

fn finish_refresh(
    dir: &Path,
    agent: BaseCodingAgent,
    result: Result<Vec<AgentModelOption>, String>,
) -> Vec<AgentModelOption> {
    match result {
        Ok(models) if valid(&models, agent) => {
            if let Err(error) = save(dir, agent, &models) {
                tracing::warn!(%error, "model cache write failed");
            }
            models
        }
        _ => load(dir, agent),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_round_trip_corruption_empty_and_agent_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let agent = BaseCodingAgent::Codex;
        let fallback = load(dir.path(), agent);
        assert_eq!(fallback.len(), 8);
        let mut models = vec![fallback[0].clone()];
        models[0].value = "future-model".into();
        models[0].effort_levels.push("future-effort".into());
        save(dir.path(), agent, &models).unwrap();
        assert_eq!(load(dir.path(), agent), models);
        assert_eq!(
            finish_refresh(dir.path(), agent, Err("offline".into())),
            models
        );
        assert_eq!(finish_refresh(dir.path(), agent, Ok(Vec::new())), models);
        assert_eq!(load(dir.path(), BaseCodingAgent::Grok).len(), 2);
        assert!(save(dir.path(), agent, &[]).is_err());
        assert_eq!(load(dir.path(), agent), models);
        let path = dir.path().join("models-Codex.json");
        std::fs::write(&path, "[]").unwrap();
        assert_eq!(load(dir.path(), agent), fallback);
        std::fs::write(&path, "broken").unwrap();
        assert_eq!(load(dir.path(), agent), fallback);
    }
}
