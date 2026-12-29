use super::*;
use std::sync::Mutex;

#[derive(Default)]
struct Memory(Mutex<String>);
impl CredentialStore for Memory {
    fn load(&self, _: &CredentialIdentity) -> anyhow::Result<String> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&self, id: &CredentialIdentity, s: &str) -> anyhow::Result<()> {
        assert_eq!(id.account, "repo.incident.key");
        *self.0.lock().unwrap() = s.to_owned();
        Ok(())
    }
    fn delete(&self, _: &CredentialIdentity) -> anyhow::Result<()> {
        unreachable!()
    }
}

#[tokio::test]
async fn only_masks_leave_keychain_and_any_byte_revokes() {
    let root = tempfile::tempdir().unwrap();
    let db = db::DBService::new_with_path(root.path().join("db"))
        .await
        .unwrap();
    let project = Uuid::new_v4();
    sqlx::query("INSERT INTO project_records(id,name,git_repo_path) VALUES (?,'example',?)")
        .bind(project)
        .bind(root.path().to_str())
        .execute(db.pool())
        .await
        .unwrap();
    let dir = root.path().join(".chro/plugins/incident");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("chro-plugin.toml");
    let source = r#"schema=1
id='incident'
version='1.0.0'
name='Incident'
kind='connector'
chro='>=0.1.0'
[needs]
secret=['key']
[[settings]]
key='key'
title='signature'
type='secret'
required=true
[connector.webhook]
signature={scheme='hmac-sha256',header='X-Signature',prefix='v1=',secret='key'}
event='/type'
accept=['open']
vars={'ticket.title'='/title'}
"#;
    fs::write(&path, source).unwrap();
    let name = "repo.incident";
    let view = || async {
        list(db.pool(), project)
            .await
            .unwrap()
            .plugins
            .into_iter()
            .find(|p| p.plugin == name)
            .unwrap()
    };
    let revision = PluginRevision {
        project_id: project.into(),
        plugin: name.into(),
        sha256: view().await.sha256,
    };
    let change = |op| {
        update(
            db.pool(),
            revision.clone(),
            op,
            "1.0.0",
            Arc::new(Memory::default()),
        )
    };
    assert!(change(Change::Enable(true)).await.is_err());
    change(Change::Trust).await.unwrap();
    assert!(change(Change::Enable(true)).await.is_err());
    let raw = "example-value-1234";
    let store = Arc::new(Memory::default());
    let saved = update(
        db.pool(),
        revision.clone(),
        Change::Secret("key".into(), raw.into()),
        "1.0.0",
        store.clone(),
    )
    .await
    .unwrap();
    assert_eq!(store.0.lock().unwrap().as_str(), raw);
    assert_eq!(saved.secret_masks["key"], "****1234");
    assert!(!serde_json::to_string(&saved).unwrap().contains(raw));
    let json: String = sqlx::query_scalar(
        "SELECT settings||secret_masks FROM plugins WHERE plugin='repo.incident'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert!(!json.contains(raw));
    change(Change::Enable(true)).await.unwrap();
    assert!(view().await.enabled);
    fs::write(&path, format!("{source}\n")).unwrap();
    assert!(!view().await.trusted);
    assert!(change(Change::Trust).await.is_err());
    fs::write(&path, source).unwrap();
    change(Change::Trust).await.unwrap();
    fs::write(dir.join("extra"), "x").unwrap();
    assert!(!view().await.trusted);
}
