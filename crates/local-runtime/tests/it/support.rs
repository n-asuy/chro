use local_runtime::LocalRuntime;
use local_runtime::RuntimeOptions;
use std::{ffi::OsString, path::Path};

static ENVIRONMENT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
pub struct Environment {
    _guard: tokio::sync::MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<OsString>)>,
}
pub async fn environment() -> Environment {
    let guard = ENVIRONMENT.lock().await;
    Environment {
        _guard: guard,
        saved: [
            "CHRO_CONFIG_PATH",
            "CHRO_WORKTREE_DIR",
            "CHRO_RUNTIME_FILE",
            "CLAUDE_BIN",
            "CODEX_BIN",
        ]
        .into_iter()
        .map(|key| (key, std::env::var_os(key)))
        .collect(),
    }
}
impl Drop for Environment {
    fn drop(&mut self) {
        for (key, value) in &self.saved {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}
pub fn configure(temp: &tempfile::TempDir) {
    std::env::set_var("CHRO_CONFIG_PATH", temp.path().join("config.json"));
    std::env::set_var("CHRO_WORKTREE_DIR", temp.path().join("worktrees"));
    std::env::remove_var("CHRO_RUNTIME_FILE");
}
pub async fn bootstrap_runtime(temp: &tempfile::TempDir) -> LocalRuntime {
    LocalRuntime::bootstrap(RuntimeOptions {
        db_path: Some(temp.path().join("test.db")),
        chats_dir: None,
    })
    .await
    .unwrap()
}
pub fn git(dir: &Path, args: &[&str]) -> String {
    let output = process::std_command("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}
pub fn init_repo(repo: &Path) {
    std::fs::create_dir_all(repo).unwrap();
    for args in [
        &["init", "--initial-branch=main"][..],
        &["config", "user.email", "test@example.com"],
        &["config", "user.name", "test"],
    ] {
        git(repo, args);
    }
}

/// Secrets kept in memory, so remote host tests never touch the OS keychain.
#[derive(Default)]
pub struct MemoryCredentials {
    values: std::sync::Mutex<
        std::collections::HashMap<local_runtime::credentials::CredentialIdentity, String>,
    >,
}

impl MemoryCredentials {
    pub fn stored(&self) -> Vec<(local_runtime::credentials::CredentialIdentity, String)> {
        self.values
            .lock()
            .unwrap()
            .iter()
            .map(|(identity, secret)| (identity.clone(), secret.clone()))
            .collect()
    }
}

impl local_runtime::credentials::CredentialStore for MemoryCredentials {
    fn load(
        &self,
        identity: &local_runtime::credentials::CredentialIdentity,
    ) -> anyhow::Result<String> {
        self.values
            .lock()
            .unwrap()
            .get(identity)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("no test credential"))
    }
    fn save(
        &self,
        identity: &local_runtime::credentials::CredentialIdentity,
        secret: &str,
    ) -> anyhow::Result<()> {
        self.values
            .lock()
            .unwrap()
            .insert(identity.clone(), secret.to_string());
        Ok(())
    }
    fn delete(
        &self,
        identity: &local_runtime::credentials::CredentialIdentity,
    ) -> anyhow::Result<()> {
        self.values.lock().unwrap().remove(identity);
        Ok(())
    }
}
