//! Read each revision once. Hash and parse the same snapshot, never a second
//! read of a path that could have changed after the trust check.
pub(crate) mod actions;
use crate::{
    credentials::{CredentialIdentity, CredentialStore},
    RuntimeError,
};
use db::{
    models::ProjectRecord,
    plugins::{
        approval_rules::evaluate,
        manifest::{self, CompiledPlugin},
        Ledger,
    },
};
use serde_json::Value;
use server_contract::plugins::*;
use sqlx::SqlitePool;
use std::{collections::BTreeMap, fs, io, path::Path, sync::Arc};
use uuid::Uuid;

#[cfg(test)]
mod tests;

fn invalid(message: &str) -> RuntimeError {
    RuntimeError::Invalid(message.into())
}

fn read_files(root: &Path) -> io::Result<BTreeMap<String, Vec<u8>>> {
    let mut pending = vec![root.to_owned()];
    let mut files = BTreeMap::new();
    let mut total = 0;
    let mut count = 0;
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            count += 1;
            if count > 2048 {
                return Err(io::Error::other("too many files"));
            }
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(path);
                continue;
            }
            if !kind.is_file() {
                return Err(io::Error::other("not a regular file"));
            }
            let name = path
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .ok_or_else(|| io::Error::other("non UTF-8 path"))?
                .replace(std::path::MAIN_SEPARATOR_STR, "/");
            use io::Read;
            let mut data = Vec::new();
            fs::File::open(path)?
                .take(16 * 1024 * 1024 + 1 - total)
                .read_to_end(&mut data)?;
            total += data.len() as u64;
            if total > 16 * 1024 * 1024 {
                return Err(io::Error::other("plugin too large"));
            }
            files.insert(name, data);
        }
    }
    Ok(files)
}

struct Snapshot {
    name: String,
    hash: String,
    result: Result<CompiledPlugin, &'static str>,
}
fn discover(root: &Path, source: &str, found: &mut Vec<Snapshot>) -> io::Result<()> {
    if !root.is_absolute() {
        return Ok(());
    }
    let base = root.join(".chro");
    let plugins = base.join("plugins");
    for path in [&base, &plugins] {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() => (),
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        }
    }
    for entry in fs::read_dir(plugins)? {
        let entry = entry?;
        let id = entry.file_name();
        let Some(id) = id.to_str().filter(|s| manifest::valid_id(s)) else {
            continue;
        };
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = format!("{source}.{id}");
        let Ok(files) = read_files(&entry.path()) else {
            found.push(Snapshot {
                name,
                hash: String::new(),
                result: Err("unreadable or unsafe plugin directory"),
            });
            continue;
        };
        let Some(bytes) = files.get("chro-plugin.toml") else {
            continue;
        };
        let hash = manifest::directory_sha256(
            files
                .iter()
                .map(|(name, data)| (name.as_str(), data.as_slice())),
        );
        let result = std::str::from_utf8(bytes)
            .map_err(|_| "invalid UTF-8")
            .and_then(|text| manifest::compile(text, source, &hash))
            .and_then(|p| {
                if p.plugin == name {
                    Ok(p)
                } else {
                    Err("plugin id differs from directory")
                }
            });
        found.push(Snapshot { name, hash, result });
    }
    Ok(())
}

fn missing(view: &PluginView) -> Vec<String> {
    let Some(m) = &view.manifest else {
        return vec![];
    };
    m.settings
        .iter()
        .filter(|s| {
            let signing = m
                .connector
                .as_ref()
                .is_some_and(|c| c.webhook.signature.secret == s.key);
            (s.required || signing)
                && if s.kind == SettingType::Secret {
                    !view.secret_masks.contains_key(&s.key)
                } else {
                    !view.settings.contains_key(&s.key)
                }
        })
        .map(|s| s.key.clone())
        .collect()
}

async fn scan(
    pool: &SqlitePool,
    project: Uuid,
) -> Result<(PluginList, Vec<CompiledPlugin>), RuntimeError> {
    let root = ProjectRecord::get(pool, project).await?.git_repo_path;
    let snapshots = tokio::task::spawn_blocking(move || -> io::Result<_> {
        let mut found = vec![];
        discover(Path::new(&root), "repo", &mut found)?;
        if let Some(home) = std::env::home_dir() {
            discover(&home, "local", &mut found)?;
        }
        found.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(found)
    })
    .await
    .map_err(|_| invalid("plugin scan failed"))??;
    let ledger = Ledger::new(pool, project);
    for name in ledger.known().await? {
        if !snapshots.iter().any(|s| s.name == name) {
            ledger.observe(&name, "", Some("plugin missing")).await?;
        }
    }
    let mut plugins = vec![];
    let mut active = vec![];
    for Snapshot { name, hash, result } in snapshots {
        let state = ledger
            .observe(&name, &hash, result.as_ref().err().copied())
            .await?;
        let mut view = PluginView {
            plugin: name,
            sha256: hash,
            manifest: result.as_ref().ok().map(|p| p.manifest.clone()),
            trusted: state.trusted,
            enabled: state.enabled,
            approved_sha256: state.approved_sha256,
            approved_by: state.approved_by,
            approved_at: state.approved_at,
            settings: state.settings.0,
            secret_masks: state.secret_masks.0,
            last_error: state.last_error,
            missing: vec![],
        };
        view.missing = missing(&view);
        view.enabled &= view.trusted && view.missing.is_empty();
        if let Ok(plugin) = result {
            if view.enabled {
                active.push(plugin)
            }
        }
        plugins.push(view);
    }
    Ok((PluginList { plugins }, active))
}
pub async fn list(pool: &SqlitePool, project: Uuid) -> Result<PluginList, RuntimeError> {
    Ok(scan(pool, project).await?.0)
}
pub async fn decide(
    pool: &SqlitePool,
    project: Uuid,
    actions: &[PolicyAction],
) -> Result<PolicyVerdict, RuntimeError> {
    let active = scan(pool, project).await?.1;
    let mut verdict = PolicyVerdict::default();
    for action in actions {
        let v = evaluate(&active, action);
        verdict.decision = verdict.decision.max(v.decision);
        verdict.rule_matches.extend(v.rule_matches);
        verdict.trace.extend(v.trace);
    }
    Ok(verdict)
}

pub enum Change {
    Trust,
    Enable(bool),
    Settings(BTreeMap<String, Value>),
    Secret(String, String),
}
fn valid_setting(setting: &Setting, v: &Value) -> bool {
    match setting.kind {
        SettingType::String => v.as_str().is_some_and(|s| !s.trim().is_empty()),
        SettingType::Integer => v.is_i64(),
        SettingType::Boolean => v.is_boolean(),
        SettingType::Enum => v
            .as_str()
            .is_some_and(|s| setting.options.iter().any(|o| o == s)),
        SettingType::Secret => false,
    }
}

pub async fn update(
    pool: &SqlitePool,
    revision: PluginRevision,
    change: Change,
    version: &str,
    store: Arc<dyn CredentialStore>,
) -> Result<PluginView, RuntimeError> {
    static WRITES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = WRITES.lock().await;
    let project = revision.project_id.into();
    let name = &revision.plugin;
    let hash = &revision.sha256;
    let find = |list: PluginList| {
        list.plugins
            .into_iter()
            .find(|v| v.plugin == *name && v.sha256 == *hash)
            .ok_or_else(|| invalid("plugin revision changed"))
    };
    let mut view = find(list(pool, project).await?)?;
    let manifest = view
        .manifest
        .as_ref()
        .ok_or_else(|| invalid("invalid manifest"))?;
    let ledger = Ledger::new(pool, project);
    if !view.trusted && !matches!(change, Change::Trust) {
        return Err(invalid("untrusted revision"));
    }
    let ok = match change {
        Change::Trust => {
            if !manifest::compatible(manifest, version) {
                return Err(invalid("incompatible Chro version"));
            }
            view.trusted || ledger.trust(name, hash).await?
        }
        Change::Enable(enabled) => {
            if enabled && !view.missing.is_empty() {
                return Err(invalid("missing required settings"));
            }
            ledger.enable(name, hash, enabled).await?
        }
        change => {
            match change {
                Change::Settings(values) => {
                    for (key, v) in values {
                        let s = manifest
                            .settings
                            .iter()
                            .find(|s| s.key == key && s.kind != SettingType::Secret)
                            .ok_or_else(|| invalid("unknown or secret setting"))?;
                        if v.is_null() {
                            view.settings.remove(&key);
                        } else if valid_setting(s, &v) {
                            view.settings.insert(key, v);
                        } else {
                            return Err(invalid("invalid setting type or value"));
                        }
                    }
                }
                Change::Secret(key, value) => {
                    if !manifest
                        .settings
                        .iter()
                        .any(|s| s.key == key && s.kind == SettingType::Secret)
                        || value.trim().is_empty()
                    {
                        return Err(invalid("invalid secret setting"));
                    }
                    let identity = CredentialIdentity::plugin(project, name, &key)
                        .map_err(|_| invalid("keychain unavailable"))?;
                    let suffix = value
                        .chars()
                        .skip(value.chars().count().saturating_sub(4))
                        .collect::<String>();
                    let mask = if value.chars().count() <= 4 {
                        "****".into()
                    } else {
                        format!("****{suffix}")
                    };
                    if !matches!(
                        tokio::task::spawn_blocking(move || store.save(&identity, &value)).await,
                        Ok(Ok(()))
                    ) {
                        ledger.error(name, hash, "keychain write failed").await?;
                        return Err(invalid("keychain write failed"));
                    }
                    view.secret_masks.insert(key, mask);
                }
                _ => unreachable!(),
            }
            ledger
                .configure(
                    name,
                    hash,
                    &view.settings,
                    &view.secret_masks,
                    missing(&view).is_empty(),
                )
                .await?
        }
    };
    if !ok {
        return Err(invalid("plugin revision changed"));
    }
    find(list(pool, project).await?)
}
