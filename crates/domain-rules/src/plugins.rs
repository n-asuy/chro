//! No filesystem access here. Callers supply the exact bytes they read.
use regex::{Regex, RegexBuilder};
use semver::Version;
pub use server_contract::plugins::{Manifest, PluginKind, SettingType};
use server_contract::plugins::{Rule, Webhook};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

pub fn directory_sha256<'a>(files: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> String {
    let mut files: Vec<_> = files.into_iter().collect();
    files.sort_unstable();
    let mut hash = Sha256::new();
    for (name, bytes) in files {
        for part in [name.as_bytes(), bytes] {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part);
        }
    }
    format!("{:x}", hash.finalize())
}

#[derive(Debug)]
pub struct CompiledPlugin {
    pub plugin: String,
    pub sha256: String,
    pub manifest: Manifest,
    pub(crate) patterns: Vec<Patterns>,
}
#[derive(Debug)]
pub(crate) struct Patterns {
    pub paths: Vec<Regex>,
    pub diff: Vec<Regex>,
    pub commands: Vec<Regex>,
}

fn glob(path: &str) -> Result<String, &'static str> {
    if path.starts_with('/') || path.contains(['\\', ':']) || path.split('/').any(|p| p == "..") {
        return Err("unsafe glob");
    }
    let mut result = String::from(r"\A");
    let mut chars = path.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.next_if_eq(&'*').is_some() => {
                if chars.next_if_eq(&'/').is_some() {
                    result.push_str("(?:.*/)?")
                } else {
                    result.push_str(".*")
                }
            }
            '*' => result.push_str("[^/]*"),
            '?' => result.push_str("[^/]"),
            _ => result.push_str(&regex::escape(&c.to_string())),
        }
    }
    result.push_str(r"\z");
    Ok(result)
}

fn patterns(rule: &Rule, manifest: &Manifest) -> Result<Patterns, &'static str> {
    let when = &rule.when;
    if (!when.paths.is_empty() || !when.diff_matches.is_empty())
        && !manifest.needs.diff.as_ref().is_some_and(|n| n.read)
    {
        return Err("missing diff.read");
    }
    if !when.commands.is_empty() && !manifest.needs.command.as_ref().is_some_and(|n| n.inspect) {
        return Err("missing command.inspect");
    }
    let build = |items: &[String], paths: bool| -> Result<Vec<Regex>, &'static str> {
        items
            .iter()
            .map(|s| {
                if s.is_empty() || s.len() > 1024 {
                    return Err("invalid pattern length");
                }
                let expr = if paths { glob(s)? } else { s.clone() };
                RegexBuilder::new(&expr)
                    .size_limit(512 * 1024)
                    .build()
                    .map_err(|_| "invalid regex")
            })
            .collect()
    };
    Ok(Patterns {
        paths: build(&when.paths, true)?,
        diff: build(&when.diff_matches, false)?,
        commands: build(&when.commands, false)?,
    })
}

pub fn valid_id(id: &str) -> bool {
    id.len() <= 128
        && id.split('-').all(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}
fn identifier(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}
fn host(s: &str) -> bool {
    s.len() <= 253
        && s.split('.').all(|p| {
            !p.is_empty()
                && p.len() <= 63
                && !p.starts_with('-')
                && !p.ends_with('-')
                && p.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}
fn pointer(s: &str) -> bool {
    (s.is_empty() || s.starts_with('/'))
        && s.split('~')
            .skip(1)
            .all(|part| part.starts_with(['0', '1']))
}
fn webhook_valid(h: &Webhook, secrets: &HashSet<&str>) -> bool {
    let s = &h.signature;
    s.scheme == "hmac-sha256"
        && secrets.contains(s.secret.as_str())
        && !s.header.is_empty()
        && s.header.len() < 256
        && s.header
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        && s.prefix.bytes().all(|c| c.is_ascii_graphic())
        && pointer(&h.event)
        && !h.accept.is_empty()
        && h.accept.iter().all(|e| !e.trim().is_empty())
        && h.vars.iter().all(|(name, p)| {
            name.split('.').all(identifier)
                && name.split('.').count() <= 32
                && pointer(p)
                && !name
                    .match_indices('.')
                    .any(|(i, _)| h.vars.contains_key(&name[..i]))
        })
}
pub fn compile(toml: &str, source: &str, sha256: &str) -> Result<CompiledPlugin, &'static str> {
    if toml.len() > 256 * 1024 {
        return Err("manifest too large");
    }
    // TOML diagnostics include source snippets. Never return those to clients.
    let manifest: Manifest = toml::from_str(toml).map_err(|_| "invalid manifest schema")?;
    if manifest.schema != 1
        || !valid_id(&manifest.id)
        || manifest.name.trim().is_empty()
        || Version::parse(&manifest.version).is_err()
        || minimum(&manifest).is_none()
    {
        return Err("invalid plugin identity or version");
    }
    let mut keys = HashSet::new();
    let mut secrets = HashSet::new();
    for s in &manifest.settings {
        if !identifier(&s.key)
            || !keys.insert(&s.key)
            || s.title.trim().is_empty()
            || (s.kind == SettingType::Enum) == s.options.is_empty()
        {
            return Err("invalid setting");
        }
        if s.kind == SettingType::Secret {
            secrets.insert(s.key.as_str());
        }
    }
    let needs = &manifest.needs;
    match manifest.kind {
        PluginKind::Policy => {
            if needs.net.is_some()
                || needs.secret.is_some()
                || !secrets.is_empty()
                || manifest.connector.is_some()
                || manifest.rules.is_empty()
            {
                return Err("invalid policy permissions");
            }
        }
        PluginKind::Connector => {
            if needs.diff.is_some()
                || needs.command.is_some()
                || !manifest.rules.is_empty()
                || needs
                    .net
                    .as_ref()
                    .is_some_and(|n| n.https.iter().any(|h| !host(h)))
                || !needs.secret.as_ref().is_some_and(|names| {
                    names.len() == secrets.len()
                        && secrets.iter().all(|s| names.iter().any(|name| name == s))
                })
                || !manifest
                    .connector
                    .as_ref()
                    .is_some_and(|c| webhook_valid(&c.webhook, &secrets))
            {
                return Err("invalid connector or permissions");
            }
        }
    }
    let mut ids = HashSet::new();
    let mut compiled = Vec::new();
    let mut count = 0;
    for rule in &manifest.rules {
        count += rule.when.paths.len() + rule.when.commands.len() + rule.when.diff_matches.len();
        if count > 128
            || rule.id.trim().is_empty()
            || !ids.insert(&rule.id)
            || rule.on.is_empty()
            || rule.title.trim().is_empty()
            || rule.reason.trim().is_empty()
            || rule.approvers.is_empty()
            || rule.approvers.iter().any(|a| a.trim().is_empty())
        {
            return Err("invalid rule");
        }
        compiled.push(patterns(rule, &manifest)?);
    }
    Ok(CompiledPlugin {
        plugin: format!("{source}.{}", manifest.id),
        sha256: sha256.into(),
        manifest,
        patterns: compiled,
    })
}
fn minimum(manifest: &Manifest) -> Option<Version> {
    Version::parse(manifest.chro.strip_prefix(">=")?.trim()).ok()
}
pub fn compatible(manifest: &Manifest, version: &str) -> bool {
    minimum(manifest)
        .zip(Version::parse(version).ok())
        .is_some_and(|(min, actual)| actual >= min)
}
