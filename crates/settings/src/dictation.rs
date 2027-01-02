//! Profile-specific speech preferences. Credentials live in the platform store.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DictationEndpointConfig {
    #[default]
    OnDevice,
    Remote {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default)]
        has_api_key: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DictationSettings {
    pub endpoint: DictationEndpointConfig,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl DictationSettings {
    pub fn load() -> Result<Self> {
        Self::load_in(&crate::app_data_dir())
    }

    pub fn load_in(dir: &Path) -> Result<Self> {
        match fs::read(dir.join("dictation.json")) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Merge into the latest document while holding the profile writer lock.
    pub fn update_in(dir: &Path, edit: impl FnOnce(&mut Self)) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("dictation.lock"))?;
        lock.lock()?;
        let mut settings = Self::load_in(dir)?;
        edit(&mut settings);
        crate::backend::atomic_write(
            &dir.join("dictation.json"),
            &serde_json::to_vec_pretty(&settings)?,
        )?;
        Ok(settings)
    }
}

/// Pass this key to the platform credential store. A change of destination
/// must never carry the previous server's credential to a new host.
pub fn dictation_token_key(url: &str) -> String {
    format!(
        "com.chro-ai.desktop.dictation/{}",
        url.trim().trim_end_matches('/')
    )
}

pub fn store_dictation_token<T>(
    url: &str,
    token: &str,
    write: impl FnOnce(&str, &str, &[u8]) -> T,
) -> T {
    write(&dictation_token_key(url), "owner", token.as_bytes())
}

pub fn read_dictation_token(credential: Option<(String, Vec<u8>)>) -> Result<String> {
    let (account, bytes) = credential.context("Missing dictation credential")?;
    let token =
        String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("Invalid dictation credential"))?;
    anyhow::ensure!(
        account == "owner" && !token.trim().is_empty(),
        "Invalid dictation credential"
    );
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_updates_replace_the_file_and_keep_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dictation.json");
        assert_eq!(
            DictationSettings::load_in(dir.path()).unwrap(),
            DictationSettings::default()
        );
        let original = br#"{"future":[42]}"#;
        fs::write(&path, original).unwrap();
        let mut old = fs::File::open(&path).unwrap();
        let updated = DictationSettings::update_in(dir.path(), |prefs| {
            prefs.endpoint = DictationEndpointConfig::Remote {
                url: "ssh://box:80".into(),
                model: None,
                has_api_key: true,
            };
        })
        .unwrap();
        let mut bytes = vec![];
        std::io::Read::read_to_end(&mut old, &mut bytes).unwrap();
        assert_eq!(bytes, original);
        assert_eq!(updated.extra["future"][0], 42);
        assert_eq!(updated, DictationSettings::load_in(dir.path()).unwrap());
        assert!(dir.path().join("dictation.lock").exists());
    }

    #[test]
    fn credentials_are_bound_to_the_endpoint() {
        let url = "ssh://box:80";
        assert_eq!(
            dictation_token_key(url),
            dictation_token_key(" ssh://box:80/ ")
        );
        assert_ne!(
            dictation_token_key(url),
            dictation_token_key("ssh://other:80")
        );
        let credential = store_dictation_token(url, "value", |key, account, bytes| {
            assert_eq!(key, dictation_token_key(url));
            (account.into(), bytes.to_vec())
        });
        assert_eq!(read_dictation_token(Some(credential)).unwrap(), "value");
        assert!(read_dictation_token(None).is_err());
    }
}
