//! Moving git objects between this computer and a session's cloud machine
//! over git's smart HTTP protocol. This computer always opens the connection:
//! it pushes the state a turn starts from and fetches the state it ends in.
//! The negotiation sends only objects the other side lacks.
use super::git::git_output;
use anyhow::{bail, Result};
use std::path::Path;
use uuid::Uuid;

/// The refs a session uses, here and on its machine.
pub mod refs {
    use uuid::Uuid;

    /// The state a turn started from, as sent to the machine.
    pub fn snapshot(session: Uuid, turn: Uuid) -> String {
        format!("refs/chro/sessions/{session}/snapshot/{turn}")
    }
    /// The state a turn ended in. On the machine `turn` is its own run id;
    /// here it is the run id of this computer's turn.
    pub fn result(session: Uuid, turn: Uuid) -> String {
        format!("refs/chro/sessions/{session}/result/{turn}")
    }
    /// This computer's state, set aside when a result replaced it.
    pub fn local(session: Uuid, turn: Uuid) -> String {
        format!("refs/chro/sessions/{session}/local/{turn}")
    }
    /// Where the states of nested repositories go beside each of the above
    /// (see `checkout::nested_ref`). A ref cannot also be a directory, so
    /// they live in a namespace of their own.
    pub fn snapshot_nested(session: Uuid, turn: Uuid) -> String {
        format!("refs/chro/sessions/{session}/snapshot-nested/{turn}")
    }
    pub fn result_nested(session: Uuid, turn: Uuid) -> String {
        format!("refs/chro/sessions/{session}/result-nested/{turn}")
    }
    pub fn local_nested(session: Uuid, turn: Uuid) -> String {
        format!("refs/chro/sessions/{session}/local-nested/{turn}")
    }
    /// The session and turn a snapshot ref names.
    pub fn parse_snapshot(reference: &str) -> Option<(Uuid, Uuid)> {
        let rest = reference.strip_prefix("refs/chro/sessions/")?;
        let (session, rest) = rest.split_once('/')?;
        let turn = rest.strip_prefix("snapshot/")?;
        Some((session.parse().ok()?, turn.parse().ok()?))
    }
}

/// A session's repository on its machine, and the credential to reach it.
pub struct Remote {
    pub url: String,
    token: String,
}

impl Remote {
    pub fn new(endpoint: &str, session: Uuid, token: impl Into<String>) -> Self {
        Self {
            url: format!("{}/git/{session}", endpoint.trim_end_matches('/')),
            token: token.into(),
        }
    }

    /// Configuration for the one git process: the token travels in its
    /// environment (not its arguments, which other processes can list), and
    /// nothing is stored in the repository's configuration.
    fn env(&self) -> Vec<(String, String)> {
        let header = format!("cf-access-token: {}", self.token);
        let config = [
            ("http.extraHeader", header.as_str()),
            // A redirect means the gateway wants a new sign-in.
            ("http.followRedirects", "false"),
            ("transfer.fsckObjects", "true"),
            ("protocol.version", "2"),
            ("core.askPass", ""),
        ];
        let mut env = vec![("GIT_CONFIG_COUNT".to_string(), config.len().to_string())];
        for (i, (key, value)) in config.iter().enumerate() {
            env.push((format!("GIT_CONFIG_KEY_{i}"), key.to_string()));
            env.push((format!("GIT_CONFIG_VALUE_{i}"), value.to_string()));
        }
        env
    }

    async fn run(&self, repo: &Path, args: &[&str]) -> Result<()> {
        let env = self.env();
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let output = git_output(repo, args, &env).await?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(describe_failure(&stderr))
    }

    /// Sends `commit` to the machine as `dst`, a new ref there.
    pub async fn push(&self, repo: &Path, commit: &str, dst: &str) -> Result<()> {
        self.push_all(repo, &[(commit.to_string(), dst.to_string())])
            .await
    }

    /// Sends each commit to the machine as its ref there, in one negotiation.
    pub async fn push_all(&self, repo: &Path, refs: &[(String, String)]) -> Result<()> {
        let refspecs: Vec<String> = refs
            .iter()
            .map(|(commit, dst)| format!("{commit}:{dst}"))
            .collect();
        let mut args = vec![
            "push",
            "--quiet",
            "--no-verify",
            "--no-recurse-submodules",
            &self.url,
        ];
        args.extend(refspecs.iter().map(String::as_str));
        self.run(repo, &args).await
    }

    /// Fetches the machine's `src` into this repository's `dst`, and nothing else.
    pub async fn fetch(&self, repo: &Path, src: &str, dst: &str) -> Result<()> {
        self.fetch_all(repo, &[(src.to_string(), dst.to_string())])
            .await
    }

    /// Fetches each `src` into its `dst` (patterns allowed on both sides), in
    /// one negotiation.
    pub async fn fetch_all(&self, repo: &Path, refs: &[(String, String)]) -> Result<()> {
        let refspecs: Vec<String> = refs
            .iter()
            .map(|(src, dst)| format!("+{src}:{dst}"))
            .collect();
        let mut args = vec![
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            &self.url,
        ];
        args.extend(refspecs.iter().map(String::as_str));
        self.run(repo, &args).await
    }
}

impl Remote {
    fn lfs_request(&self, method: reqwest::Method, oid: &str) -> Result<reqwest::RequestBuilder> {
        if !super::lfs::valid_oid(oid) {
            bail!("Invalid LFS object id");
        }
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(client
            .request(method, format!("{}/lfs/{oid}", self.url))
            .header("cf-access-token", &self.token))
    }

    fn lfs_failure(status: reqwest::StatusCode) -> anyhow::Error {
        let code = status.as_u16();
        anyhow::anyhow!(describe_failure(&format!(
            "The requested URL returned error: {code}"
        )))
    }

    /// Whether the machine has the LFS object `oid`.
    pub async fn lfs_has(&self, oid: &str) -> Result<bool> {
        let response = self.lfs_request(reqwest::Method::HEAD, oid)?.send().await?;
        match response.status().as_u16() {
            200 => Ok(true),
            404 => Ok(false),
            _ => Err(Self::lfs_failure(response.status())),
        }
    }

    /// Sends the LFS object `oid`, stored at `path` here, to the machine.
    pub async fn lfs_upload(&self, oid: &str, path: &Path) -> Result<()> {
        let file = tokio::fs::File::open(path).await?;
        let length = file.metadata().await?.len();
        let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::new(file));
        let response = self
            .lfs_request(reqwest::Method::PUT, oid)?
            .header(reqwest::header::CONTENT_LENGTH, length)
            .body(body)
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(Self::lfs_failure(response.status()));
        }
        Ok(())
    }

    /// Brings the LFS object `oid` from the machine into `storage` here.
    pub async fn lfs_download(&self, oid: &str, storage: &Path) -> Result<()> {
        use futures::StreamExt;
        use tokio::io::AsyncWriteExt;
        let response = self.lfs_request(reqwest::Method::GET, oid)?.send().await?;
        if !response.status().is_success() {
            return Err(Self::lfs_failure(response.status()));
        }
        let staging_dir = storage.join("tmp");
        tokio::fs::create_dir_all(&staging_dir).await?;
        let staged = staging_dir.join(format!("{oid}.chro-download"));
        let mut file = tokio::fs::File::create(&staged).await?;
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            file.write_all(&chunk?).await?;
        }
        file.sync_all().await?;
        drop(file);
        super::lfs::store_file(storage, oid, &staged).await
    }
}

/// What a failed transfer tells the person. The gateway answers a stale
/// sign-in with a redirect to its login page and a refused account with 403.
fn describe_failure(stderr: &str) -> String {
    let lower = stderr.to_lowercase();
    if [
        "error: 301",
        "error: 302",
        "error: 303",
        "error: 307",
        "error: 401",
    ]
    .iter()
    .any(|code| lower.contains(code))
    {
        return "Cloud sign-in expired. Sign in again.".into();
    }
    if lower.contains("error: 403") {
        return "This account cannot use cloud sessions".into();
    }
    format!("Cloud transfer failed: {}", stderr.trim())
}

/// A session's refs, kept apart from every other session's.
pub fn session_of(reference: &str) -> Option<Uuid> {
    reference
        .strip_prefix("refs/chro/sessions/")?
        .split('/')
        .next()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::git::git;

    #[test]
    fn a_stale_sign_in_reads_as_one() {
        assert_eq!(
            describe_failure(
                "fatal: unable to access 'https://x/git/y/': The requested URL returned error: 302"
            ),
            "Cloud sign-in expired. Sign in again."
        );
        assert_eq!(
            describe_failure(
                "fatal: unable to access 'https://x/': The requested URL returned error: 403"
            ),
            "This account cannot use cloud sessions"
        );
    }

    #[test]
    fn the_token_stays_out_of_the_arguments() {
        let remote = Remote::new("https://machine.example.test/", Uuid::nil(), "secret");
        assert_eq!(
            remote.url,
            format!("https://machine.example.test/git/{}", Uuid::nil())
        );
        let env = remote.env();
        assert!(env.iter().any(|(_, v)| v == "cf-access-token: secret"));
        assert!(!remote.url.contains("secret"));
    }

    #[test]
    fn refs_name_their_session() {
        let (session, turn) = (Uuid::new_v4(), Uuid::new_v4());
        for reference in [
            refs::snapshot(session, turn),
            refs::result(session, turn),
            refs::local(session, turn),
        ] {
            assert_eq!(session_of(&reference), Some(session));
        }
        assert_eq!(session_of("refs/heads/main"), None);
    }

    /// Over a local path git negotiates the same way it does over HTTP, so
    /// this checks the refspecs: one ref goes out, one ref comes back.
    #[tokio::test]
    async fn push_and_fetch_move_exactly_the_named_refs() {
        let temp = tempfile::tempdir().unwrap();
        let local = temp.path().join("local");
        let machine = temp.path().join("machine");
        for dir in [&local, &machine] {
            tokio::fs::create_dir_all(dir).await.unwrap();
            git(dir, &["init", "-q", "-b", "main"]).await.unwrap();
            git(dir, &["config", "user.name", "Test"]).await.unwrap();
            git(dir, &["config", "user.email", "test@example.test"])
                .await
                .unwrap();
        }
        tokio::fs::write(local.join("a.txt"), "a").await.unwrap();
        git(&local, &["add", "."]).await.unwrap();
        git(&local, &["commit", "-q", "-m", "a"]).await.unwrap();
        let head = git(&local, &["rev-parse", "HEAD"]).await.unwrap();
        let remote = Remote {
            url: machine.to_str().unwrap().to_string(),
            token: "unused".into(),
        };
        let (session, turn) = (Uuid::new_v4(), Uuid::new_v4());
        remote
            .push(&local, &head, &refs::snapshot(session, turn))
            .await
            .unwrap();
        assert_eq!(
            git(&machine, &["for-each-ref", "--format=%(refname)"])
                .await
                .unwrap(),
            refs::snapshot(session, turn)
        );

        git(&machine, &["update-ref", "refs/heads/elsewhere", &head])
            .await
            .unwrap();
        git(
            &machine,
            &["update-ref", &refs::result(session, turn), &head],
        )
        .await
        .unwrap();
        remote
            .fetch(
                &local,
                &refs::result(session, turn),
                &refs::result(session, turn),
            )
            .await
            .unwrap();
        let local_refs = git(&local, &["for-each-ref", "--format=%(refname)"])
            .await
            .unwrap();
        assert!(local_refs.contains(&refs::result(session, turn)));
        assert!(!local_refs.contains("elsewhere"));
    }
}
