use super::credential_build::{self, BuildKind};
use crate::credentials::{CredentialIdentity, CredentialStore, KeychainCredentials};
use anyhow::{bail, Context, Result};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD},
    Engine,
};
use crypto_box::{
    aead::{Aead, OsRng},
    PublicKey, SalsaBox, SecretKey,
};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Why a sign-in did not complete, named for what the person can do next.
/// Carried as the error itself (not parsed back out of messages), and sent to
/// the desktop as its snake_case code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SignInError {
    NotConfigured,
    Unreachable,
    Cancelled,
    TimedOut,
    NotAllowed,
    Failed,
}

impl std::fmt::Display for SignInError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotConfigured => "Cloud is not configured",
            Self::Unreachable => "Cannot reach cloud service",
            Self::Cancelled => "Cloud sign-in cancelled",
            Self::TimedOut => "Cloud sign-in timed out. Sign in again.",
            Self::NotAllowed => "This account cannot use cloud sessions",
            Self::Failed => "Could not sign in to Cloud",
        })
    }
}

impl std::error::Error for SignInError {}

impl SignInError {
    fn of(error: &anyhow::Error) -> Self {
        // `downcast_ref` on the anyhow error also finds a value attached with
        // `.context(..)`; the chain finds one wrapped by a later context.
        error
            .downcast_ref::<Self>()
            .or_else(|| error.chain().find_map(|cause| cause.downcast_ref()))
            .copied()
            .unwrap_or(Self::Failed)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct CloudSettings {
    pub control_plane_url: String,
    pub audience: String,
    /// Access's encrypted credential transfer relay, independent of the operator.
    pub transfer_url: String,
}

pub fn validate_url(value: &str) -> Result<Url> {
    let url = Url::parse(value)?;
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if (url.scheme() != "https" && !(url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!("Cloud URL must use HTTPS (HTTP is allowed only on loopback)");
    }
    Ok(url)
}

fn settings_path() -> Result<PathBuf> {
    settings_path_for_profile(settings::isolated_app_data_dir(), || {
        std::env::var_os("CHRO_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| dirs::config_dir().map(|p| p.join("chro")))
    })
}

fn settings_path_for_profile(
    profile: Option<PathBuf>,
    default_base: impl FnOnce() -> Option<PathBuf>,
) -> Result<PathBuf> {
    // An explicit profile must not inspect the normal profile's configuration,
    // even while passive status is deciding whether Cloud is configured.
    let base = profile
        .or_else(default_base)
        .context("Cannot locate cloud configuration")?;
    Ok(base.join("cloud-settings.json"))
}

// A release can outlive its compiled Access application. Passive credential
// checks must use the same audience as the most recent sign-in at this origin.
fn discovered_audience() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

impl CloudSettings {
    /// The directory of this profile's Cloud settings. Other connection
    /// settings of the profile (the remote host registry) live beside them.
    pub fn directory() -> Result<PathBuf> {
        let path = settings_path()?;
        Ok(path.parent().map(PathBuf::from).unwrap_or_default())
    }

    pub fn load() -> Result<Self> {
        Self::load_from(
            &settings_path()?,
            std::env::var("CHRO_CLOUD_ACCESS_AUDIENCE").ok(),
        )
    }

    fn load_from(path: &Path, audience: Option<String>) -> Result<Self> {
        let file = if path.exists() {
            Some(serde_json::from_slice::<Self>(&std::fs::read(path)?)?)
        } else {
            None
        };
        Self::resolve(
            std::env::var("CHRO_CLOUD_CONTROL_PLANE_URL").ok(),
            audience,
            std::env::var("CHRO_CLOUD_TRANSFER_URL").ok(),
            file,
            option_env!("CHRO_CLOUD_CONTROL_PLANE_URL"),
            option_env!("CHRO_CLOUD_ACCESS_AUDIENCE"),
        )
    }

    fn resolve(
        url: Option<String>,
        audience: Option<String>,
        transfer: Option<String>,
        file: Option<Self>,
        built_url: Option<&str>,
        built_audience: Option<&str>,
    ) -> Result<Self> {
        let control_plane_url = url
            .or_else(|| file.as_ref().map(|s| s.control_plane_url.clone()))
            .or_else(|| {
                built_url
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
            })
            .context(SignInError::NotConfigured)?;
        let origin = validate_url(&control_plane_url)?.origin();
        let built_audience = built_audience.filter(|s| !s.trim().is_empty());
        let audience = audience
            .or_else(|| {
                discovered_audience()
                    .lock()
                    .unwrap()
                    .get(&origin.ascii_serialization())
                    .cloned()
            })
            .or_else(|| {
                let built = validate_url(built_url?).ok()?;
                built_audience
                    .filter(|_| built.origin() == origin)
                    .map(str::to_owned)
            })
            .or_else(|| file.as_ref().map(|s| s.audience.clone()))
            .or_else(|| built_audience.map(str::to_owned))
            .context(SignInError::NotConfigured)?;
        let settings = Self {
            control_plane_url,
            audience,
            transfer_url: transfer
                .or_else(|| file.map(|s| s.transfer_url))
                .unwrap_or_else(|| "https://login.cloudflareaccess.org".into()),
        };
        validate_url(&settings.transfer_url)?;
        if settings.audience.trim().is_empty() {
            bail!("Cloud Access audience is missing");
        }
        Ok(settings)
    }
}

fn access_login_audience(location: &str) -> Option<String> {
    let url = Url::parse(location).ok()?;
    // URL parsing canonicalizes HTTPS domain names to lowercase.
    if url.scheme() != "https"
        || !url.host_str()?.ends_with(".cloudflareaccess.com")
        || !(url.path() == "/cdn-cgi/access/login"
            || url.path().starts_with("/cdn-cgi/access/login/"))
    {
        return None;
    }
    let (_, kid) = url.query_pairs().find(|(name, _)| name == "kid")?;
    (kid.len() == 64 && kid.bytes().all(|b| b.is_ascii_hexdigit())).then(|| kid.into_owned())
}

async fn probe_audience(url: &Url) -> Option<String> {
    let response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?
        .get(url.clone())
        .send()
        .await
        .ok()?;
    if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        return None;
    }
    access_login_audience(
        response
            .headers()
            .get(reqwest::header::LOCATION)?
            .to_str()
            .ok()?,
    )
}

fn repair_audience(path: &Path, url: &Url, audience: &str) -> Result<()> {
    let original = std::fs::read(path)?;
    let mut file: serde_json::Value = serde_json::from_slice(&original)?;
    let control = file["control_plane_url"]
        .as_str()
        .context("Missing Cloud URL")?;
    if validate_url(control)?.origin() != url.origin() || file["audience"] == audience {
        return Ok(());
    }
    file["audience"] = audience.into();
    let mut temp =
        tempfile::NamedTempFile::new_in(path.parent().context("Missing settings directory")?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    serde_json::to_writer_pretty(&mut temp, &file)?;
    temp.as_file().sync_all()?;
    // Leave concurrent profile edits intact.
    if std::fs::read(path)? == original {
        temp.persist(path)?;
    }
    Ok(())
}

/// The keychain service of the Cloud sign-in.
const CLOUD_SERVICE: &str = "chro-cloud-access";

impl CredentialIdentity {
    fn for_profile(settings: &CloudSettings, profile: Option<&std::path::Path>) -> Result<Self> {
        Self::with_classifier(settings, profile, &credential_build::current)
    }

    fn with_classifier(
        settings: &CloudSettings,
        profile: Option<&std::path::Path>,
        classifier: &dyn Fn() -> BuildKind,
    ) -> Result<Self> {
        Self::scoped(
            CLOUD_SERVICE,
            settings.control_plane_url.trim_end_matches('/'),
            profile,
            classifier,
        )
    }

    fn of_cloud(settings: &CloudSettings) -> Result<Self> {
        Self::for_profile(settings, settings::isolated_app_data_dir().as_deref())
    }
}

fn delete_token(identity: &CredentialIdentity, store: &dyn CredentialStore) -> Result<()> {
    store.delete(identity)
}

fn valid_token(token: &str, audience: &str) -> Result<()> {
    let part = token
        .split('.')
        .nth(1)
        .context("Invalid cloud sign-in token")?;
    let payload: serde_json::Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part)?)?;
    let expiry = payload["exp"]
        .as_u64()
        .context("Cloud sign-in token has no expiry")?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let aud = &payload["aud"];
    if expiry <= now + 30 {
        bail!("Cloud sign-in expired. Sign in again.");
    }
    if aud.as_str() != Some(audience)
        && !aud
            .as_array()
            .is_some_and(|items| items.iter().any(|v| v.as_str() == Some(audience)))
    {
        bail!("Cloud sign-in token has the wrong audience");
    }
    // The edge verifies the signature and identity on every request. This local
    // check only avoids storing expired tokens or tokens for another application.
    Ok(())
}

pub(super) fn load_token(settings: &CloudSettings) -> Result<String> {
    let token = KeychainCredentials
        .load(&CredentialIdentity::of_cloud(settings)?)
        .context("Sign in to Cloud first")?;
    valid_token(&token, &settings.audience)?;
    Ok(token)
}

/// Remove the local application credential on sign-out or Access rejection.
pub async fn sign_out() -> Result<()> {
    cancel_sign_in().await;
    {
        let mut state = attempt().lock().unwrap();
        state.error = None;
        state.credential_access_requested = false;
    }
    let settings = CloudSettings::load()?;
    tokio::task::spawn_blocking(move || {
        let _guard = credential_lock().lock().unwrap();
        delete_token(
            &CredentialIdentity::of_cloud(&settings)?,
            &KeychainCredentials,
        )
    })
    .await?
}

async fn verify_access(settings: &CloudSettings, token: &str) -> Result<()> {
    let response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?
        .get(format!(
            "{}/v1/instances",
            settings.control_plane_url.trim_end_matches('/')
        ))
        .header("cf-access-token", token)
        .send()
        .await
        .context(SignInError::Unreachable)?;
    match response.status().as_u16() {
        200..=299 => (),
        301 | 302 | 303 | 307 | 308 | 401 | 403 => return Err(SignInError::NotAllowed.into()),
        _ => return Err(SignInError::Unreachable.into()),
    }
    Ok(())
}

#[derive(Default, Serialize)]
pub struct CloudStatus {
    pub configured: bool,
    pub signed_in: bool,
    pub message: Option<String>,
    pub email: Option<String>,
    pub busy: bool,
    pub sign_in_url: Option<String>,
    pub error: Option<SignInError>,
}

/// Passive status must pass false when the beta is off. Explicit cloud actions
/// may request a credential check, including CLI sign-in's completion polling.
pub async fn status(check_credentials: bool) -> CloudStatus {
    tokio::task::spawn_blocking(move || status_blocking(check_credentials))
        .await
        .unwrap_or_else(|error| CloudStatus {
            configured: false,
            signed_in: false,
            message: Some(error.to_string()),
            ..CloudStatus::default()
        })
}

fn status_blocking(check_credentials: bool) -> CloudStatus {
    let requested = attempt()
        .lock()
        .unwrap()
        .check_credentials(check_credentials);
    let mut status = status_with_store(
        CloudSettings::load(),
        requested,
        settings::isolated_app_data_dir().as_deref(),
        &KeychainCredentials,
    );
    let attempt = attempt().lock().unwrap();
    status.busy = attempt.cancel.is_some();
    status.sign_in_url = attempt.url.clone();
    status.error = status.error.or(attempt.error);
    status
}

fn status_with_store(
    settings: Result<CloudSettings>,
    check_credentials: bool,
    profile: Option<&std::path::Path>,
    store: &dyn CredentialStore,
) -> CloudStatus {
    status_with_classifier(
        settings,
        check_credentials,
        profile,
        store,
        &credential_build::current,
    )
}

fn status_with_classifier(
    settings: Result<CloudSettings>,
    check_credentials: bool,
    profile: Option<&std::path::Path>,
    store: &dyn CredentialStore,
    classifier: &dyn Fn() -> BuildKind,
) -> CloudStatus {
    let settings = match settings {
        Err(err) => {
            return CloudStatus {
                message: Some(err.to_string()),
                error: Some(SignInError::NotConfigured),
                ..CloudStatus::default()
            }
        }
        Ok(settings) => settings,
    };
    let mut status = CloudStatus {
        configured: true,
        ..CloudStatus::default()
    };
    if check_credentials {
        let token = (|| {
            let token = store
                .load(&CredentialIdentity::with_classifier(
                    &settings, profile, classifier,
                )?)
                .context("Sign in to Cloud first")?;
            valid_token(&token, &settings.audience)?;
            Ok::<_, anyhow::Error>(token)
        })();
        match token {
            Ok(token) => {
                status.signed_in = true;
                status.email = token_email(&token);
            }
            Err(error) => status.message = Some(error.to_string()),
        }
    }
    status
}

fn token_email(token: &str) -> Option<String> {
    let part = token.split('.').nth(1)?;
    let payload: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).ok()?).ok()?;
    payload["email"].as_str().map(str::to_owned)
}

#[derive(Default)]
struct Attempt {
    credential_access_requested: bool,
    cancel: Option<tokio_util::sync::CancellationToken>,
    url: Option<String>,
    error: Option<SignInError>,
}
impl Attempt {
    fn check_credentials(&mut self, beta_or_explicit_action: bool) -> bool {
        // Deliver the final result of an explicit sign-in once. Later passive
        // polls must respect the beta switch again, including after disabling it.
        let pending = if self.cancel.is_some() {
            true
        } else {
            std::mem::take(&mut self.credential_access_requested)
        };
        beta_or_explicit_action || pending
    }
}

fn attempt() -> &'static Mutex<Attempt> {
    static ATTEMPT: OnceLock<Mutex<Attempt>> = OnceLock::new();
    ATTEMPT.get_or_init(Default::default)
}
fn credential_lock() -> &'static Mutex<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    &LOCK
}

pub async fn cancel_sign_in() {
    let mut attempt = attempt().lock().unwrap();
    if let Some(cancel) = attempt.cancel.take() {
        cancel.cancel();
    }
    attempt.url = None;
    attempt.error = Some(SignInError::Cancelled);
}

/// Start a sign-in and open its page in this computer's browser.
pub async fn begin_sign_in() -> Result<()> {
    if let Some(page) = start_sign_in().await? {
        // The URL remains available for copying if the OS cannot launch a browser.
        let _ = open::that(page);
    }
    Ok(())
}

/// Start a sign-in and return the page it is approved on, or `None` when one
/// is already waiting.
///
/// Compatible with the Access CLI transfer protocol: ephemeral Curve25519 key,
/// browser approval, long-poll, nonce-prefixed NaCl box. No credential file or
/// organization token is written; only the app token enters the OS keychain.
pub async fn start_sign_in() -> Result<Option<String>> {
    if attempt().lock().unwrap().cancel.is_some() {
        return Ok(None);
    }
    let path = settings_path()?;
    let audience = std::env::var("CHRO_CLOUD_ACCESS_AUDIENCE").ok();
    let probe = audience.is_none();
    let settings = CloudSettings::load_from(&path, audience)?;
    start_sign_in_with(&path, settings, probe).await
}

async fn start_sign_in_with(
    path: &Path,
    mut settings: CloudSettings,
    probe: bool,
) -> Result<Option<String>> {
    let control = validate_url(&settings.control_plane_url)?;
    let discovered = if probe {
        probe_audience(&control)
            .await
            .filter(|kid| *kid != settings.audience)
    } else {
        None
    };
    if let Some(kid) = &discovered {
        settings.audience.clone_from(kid);
    }
    let secret = SecretKey::generate(&mut OsRng);
    let key = URL_SAFE.encode(secret.public_key().as_bytes());
    let mut redirect = control.clone();
    redirect.set_path("/");
    redirect
        .query_pairs_mut()
        .append_pair("token", &key)
        .append_pair("aud", &settings.audience);
    let mut browser = redirect.clone();
    browser.set_path("/cdn-cgi/access/cli");
    browser
        .query_pairs_mut()
        .append_pair("redirect_url", redirect.as_str())
        .append_pair("send_org_token", "true")
        .append_pair("edge_token_transfer", "true");
    let cancel = tokio_util::sync::CancellationToken::new();
    {
        let mut state = attempt().lock().unwrap();
        if state.cancel.is_some() {
            return Ok(None);
        }
        if let Some(kid) = &discovered {
            discovered_audience()
                .lock()
                .unwrap()
                .insert(control.origin().ascii_serialization(), kid.clone());
        }
        state.credential_access_requested = true;
        state.cancel = Some(cancel.clone());
        state.url = Some(browser.to_string());
        state.error = None;
    }
    if let Some(kid) = discovered {
        let _ = repair_audience(path, &control, &kid);
    }
    tokio::spawn(async move {
        let result = tokio::select! {
            _ = cancel.cancelled() => return,
            result = tokio::time::timeout(Duration::from_secs(600), finish_sign_in(settings, secret, key, cancel.clone())) => {
                result.unwrap_or_else(|_| Err(SignInError::TimedOut.into()))
            }
        };
        let mut state = attempt().lock().unwrap();
        if !cancel.is_cancelled() {
            state.cancel = None;
            state.url = None;
            state.error = result.err().map(|e| SignInError::of(&e));
        }
    });
    Ok(Some(browser.into()))
}

/// CLI callers keep the runtime alive until the transfer has settled.
pub async fn sign_in() -> Result<()> {
    begin_sign_in().await?;
    loop {
        let status = status(true).await;
        if !status.busy {
            if status.signed_in {
                return Ok(());
            }
            return Err(status.error.unwrap_or(SignInError::Failed).into());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn finish_sign_in(
    settings: CloudSettings,
    secret: SecretKey,
    key: String,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<()> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(60))
        .build()?;
    for _ in 0..10 {
        let response = client
            .get(format!(
                "{}/transfer/{key}",
                settings.transfer_url.trim_end_matches('/')
            ))
            .send()
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error) if error.is_timeout() => continue,
            Err(error) => return Err(error).context(SignInError::Unreachable),
        };
        if response.status().is_server_error() {
            return Err(SignInError::Unreachable.into());
        }
        if response.status() != reqwest::StatusCode::OK {
            tokio::time::sleep(Duration::from_millis(250)).await;
            continue;
        }
        let peer = URL_SAFE.decode(
            response
                .headers()
                .get("service-public-key")
                .context("Missing transfer key")?
                .to_str()?,
        )?;
        let peer: [u8; 32] = peer
            .try_into()
            .map_err(|_| anyhow::anyhow!("Invalid transfer key"))?;
        let encrypted = STANDARD.decode(response.text().await?.trim())?;
        if encrypted.len() < 40 {
            bail!("Invalid encrypted sign-in response");
        }
        let cipher = SalsaBox::new(&PublicKey::from(peer), &secret);
        let decrypted = cipher
            .decrypt(encrypted[..24].into(), &encrypted[24..])
            .map_err(|_| anyhow::anyhow!("Cannot decrypt cloud sign-in response"))?;
        let value: serde_json::Value = serde_json::from_slice(&decrypted)?;
        let token = value["app_token"]
            .as_str()
            .context("Missing application token")?;
        valid_token(token, &settings.audience)?;
        verify_access(&settings, token).await?;
        let token = token.to_string();
        tokio::task::spawn_blocking(move || {
            let _guard = credential_lock().lock().unwrap();
            if cancel.is_cancelled() {
                return Err(SignInError::Cancelled.into());
            }
            KeychainCredentials
                .save(&CredentialIdentity::of_cloud(&settings)?, &token)
                .context("Cannot save cloud sign-in in OS keychain")
        })
        .await??;
        return Ok(());
    }
    Err(SignInError::TimedOut.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    use crate::credentials::audit_credential_entry;

    #[cfg(target_os = "macos")]
    #[test]
    fn credential_audit_is_present_in_the_unified_log() {
        let service = format!(
            "chro-cloud-access-development-audit-test-{}",
            std::process::id()
        );
        assert!(
            audit_credential_entry(&service),
            "unified logging is disabled for this process"
        );
        let message = format!("Cloud credential entry service={service}");
        let predicate = format!(
            "processIdentifier == {} AND composedMessage == \"Cloud credential entry service={}\"",
            std::process::id(),
            service,
        );
        for _ in 0..10 {
            let output = process::std_command("/usr/bin/log")
                .args([
                    "show",
                    "--style",
                    "ndjson",
                    "--last",
                    "1m",
                    "--info",
                    "--debug",
                    "--predicate",
                    &predicate,
                ])
                .output()
                .expect("read this process's non-secret audit log");
            assert!(output.status.success());
            let delivered = String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .any(|record| {
                    record
                        .get("eventMessage")
                        .and_then(serde_json::Value::as_str)
                        == Some(message.as_str())
                });
            if delivered {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("native credential audit did not reach the unified log");
    }

    #[test]
    fn development_classifier_never_accesses_shared_credentials_with_beta_on() {
        let settings = test_settings();
        let store = MemoryCredentials::default();
        let shared =
            CredentialIdentity::with_classifier(&settings, None, &|| BuildKind::Release).unwrap();
        store
            .values
            .lock()
            .unwrap()
            .insert(shared.clone(), "synthetic shared credential".into());
        for profile in [None, Some(std::path::Path::new("/tmp/credential-guard"))] {
            let identity =
                CredentialIdentity::with_classifier(&settings, profile, &|| BuildKind::Development)
                    .unwrap();
            assert!(identity
                .service
                .starts_with("chro-cloud-access-development"));
            store.save(&identity, "synthetic token").unwrap();
            store.load(&identity).unwrap();
            delete_token(&identity, &store).unwrap();
            let status =
                status_with_classifier(Ok(settings.clone()), true, profile, &store, &|| {
                    BuildKind::Development
                });
            assert!(!status.signed_in);
        }
        assert_eq!(
            store
                .values
                .lock()
                .unwrap()
                .get(&shared)
                .map(String::as_str),
            Some("synthetic shared credential")
        );
        assert_eq!(store.accesses.lock().unwrap().len(), 8);
        assert!(store.accesses.lock().unwrap().iter().all(|id| {
            id.service != "chro-cloud-access"
                && id.service.starts_with("chro-cloud-access-development")
        }));
    }

    #[test]
    fn only_release_classifier_without_profile_keeps_shared_identity() {
        let settings = test_settings();
        let release = || BuildKind::Release;
        let identity = CredentialIdentity::with_classifier(&settings, None, &release).unwrap();
        assert_eq!(identity.service, "chro-cloud-access");
        let isolated = CredentialIdentity::with_classifier(
            &settings,
            Some(std::path::Path::new("/tmp/release-profile")),
            &release,
        )
        .unwrap();
        assert!(isolated.service.starts_with("chro-cloud-access-profile-"));
        assert_ne!(identity, isolated);
    }

    #[test]
    fn explicit_sign_in_allows_polling_through_its_final_result_only() {
        let mut attempt = Attempt::default();
        assert!(!attempt.check_credentials(false));
        assert!(attempt.check_credentials(true));
        assert!(!attempt.check_credentials(false));
        attempt.cancel = Some(tokio_util::sync::CancellationToken::new());
        attempt.credential_access_requested = true;
        assert!(attempt.check_credentials(false));
        assert!(attempt.check_credentials(false));
        attempt.cancel = None;
        assert!(attempt.check_credentials(false));
        assert!(!attempt.check_credentials(false));
    }

    #[derive(Default)]
    struct MemoryCredentials {
        values: Mutex<std::collections::HashMap<CredentialIdentity, String>>,
        accesses: Mutex<Vec<CredentialIdentity>>,
    }

    impl CredentialStore for MemoryCredentials {
        fn load(&self, identity: &CredentialIdentity) -> Result<String> {
            self.accesses.lock().unwrap().push(identity.clone());
            self.values
                .lock()
                .unwrap()
                .get(identity)
                .cloned()
                .context("missing test credential")
        }
        fn save(&self, identity: &CredentialIdentity, token: &str) -> Result<()> {
            self.accesses.lock().unwrap().push(identity.clone());
            self.values
                .lock()
                .unwrap()
                .insert(identity.clone(), token.into());
            Ok(())
        }
        fn delete(&self, identity: &CredentialIdentity) -> Result<()> {
            self.accesses.lock().unwrap().push(identity.clone());
            self.values.lock().unwrap().remove(identity);
            Ok(())
        }
    }

    fn test_settings() -> CloudSettings {
        CloudSettings {
            control_plane_url: "https://cloud.example.test/".into(),
            audience: "test".into(),
            transfer_url: "https://relay.example.test".into(),
        }
    }

    #[test]
    fn development_credential_scope_isolates_every_override() {
        let settings = test_settings();
        let default = CredentialIdentity::for_profile(&settings, None).unwrap();
        assert_eq!(default.service, "chro-cloud-access-development");
        assert_eq!(default.account, "https://cloud.example.test");
        let first = CredentialIdentity::for_profile(
            &settings,
            Some(std::path::Path::new("/tmp/profile-a")),
        )
        .unwrap();
        let again = CredentialIdentity::for_profile(
            &settings,
            Some(std::path::Path::new("/tmp/profile-a")),
        )
        .unwrap();
        let other = CredentialIdentity::for_profile(
            &settings,
            Some(std::path::Path::new("/tmp/profile-b")),
        )
        .unwrap();
        assert_eq!(first, again);
        assert_ne!(first.service, default.service);
        assert_ne!(first.service, other.service);
        let explicit_default =
            CredentialIdentity::for_profile(&settings, Some(&settings::app_data_dir())).unwrap();
        assert_ne!(explicit_default.service, default.service);
    }

    #[test]
    fn credential_profile_identity_is_stable_before_directory_creation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new-profile");
        let settings = test_settings();
        let before = CredentialIdentity::for_profile(&settings, Some(&path)).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert_eq!(
            before,
            CredentialIdentity::for_profile(&settings, Some(&path)).unwrap()
        );
        assert_eq!(
            before,
            CredentialIdentity::for_profile(&settings, Some(&path.join("nested/.."))).unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_parent_paths_cannot_alias_another_profiles_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("elsewhere/nested");
        std::fs::create_dir_all(&nested).unwrap();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&nested, &alias).unwrap();
        let settings = test_settings();
        let actual = dir.path().join("elsewhere/profile");
        let lexical = dir.path().join("profile");
        let through_alias =
            CredentialIdentity::for_profile(&settings, Some(&alias.join("../profile"))).unwrap();
        assert_eq!(
            through_alias,
            CredentialIdentity::for_profile(&settings, Some(&actual)).unwrap()
        );
        assert_ne!(
            through_alias,
            CredentialIdentity::for_profile(&settings, Some(&lexical)).unwrap()
        );
    }

    #[test]
    fn status_with_beta_off_never_accesses_credentials() {
        let store = MemoryCredentials::default();
        let status = status_with_store(Ok(test_settings()), false, None, &store);
        assert!(status.configured);
        assert!(!status.signed_in);
        assert!(status.email.is_none());
        assert!(store.accesses.lock().unwrap().is_empty());
    }

    #[test]
    fn enabled_status_reads_only_its_profile_and_validates_token() {
        let store = MemoryCredentials::default();
        let settings = test_settings();
        let profile = std::path::Path::new("/tmp/profile-a");
        let identity = CredentialIdentity::for_profile(&settings, Some(profile)).unwrap();
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&serde_json::json!({
            "aud":"test", "exp": SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() + 3600,
            "email":"profile@example.test"
        })).unwrap());
        store
            .save(&identity, &format!("header.{payload}.signature"))
            .unwrap();
        store.accesses.lock().unwrap().clear();
        let status = status_with_store(Ok(settings), true, Some(profile), &store);
        assert!(status.signed_in);
        assert_eq!(status.email.as_deref(), Some("profile@example.test"));
        assert_eq!(*store.accesses.lock().unwrap(), vec![identity]);
    }

    #[test]
    fn sign_out_deletes_only_the_current_profiles_credential() {
        let store = MemoryCredentials::default();
        let settings = test_settings();
        let default = CredentialIdentity::for_profile(&settings, None).unwrap();
        let first = CredentialIdentity::for_profile(
            &settings,
            Some(std::path::Path::new("/tmp/profile-a")),
        )
        .unwrap();
        let other = CredentialIdentity::for_profile(
            &settings,
            Some(std::path::Path::new("/tmp/profile-b")),
        )
        .unwrap();
        for identity in [&default, &first, &other] {
            store.save(identity, "synthetic token").unwrap();
        }
        store.accesses.lock().unwrap().clear();
        delete_token(&first, &store).unwrap();
        delete_token(&first, &store).unwrap();
        assert_eq!(
            *store.accesses.lock().unwrap(),
            vec![first.clone(), first.clone()]
        );
        let values = store.values.lock().unwrap();
        assert!(values.contains_key(&default));
        assert!(values.contains_key(&other));
        assert!(!values.contains_key(&first));
    }

    #[test]
    fn isolated_cloud_configuration_never_consults_the_default_directory() {
        let profile = PathBuf::from("/tmp/cloud-isolated-profile");
        assert_eq!(
            settings_path_for_profile(Some(profile.clone()), || {
                panic!("isolated status must not inspect normal Cloud configuration")
            })
            .unwrap(),
            profile.join("cloud-settings.json")
        );
    }

    #[test]
    fn normal_cloud_configuration_keeps_its_existing_location() {
        let default = PathBuf::from("/tmp/normal-cloud-config");
        assert_eq!(
            settings_path_for_profile(None, || Some(default.clone())).unwrap(),
            default.join("cloud-settings.json")
        );
        assert!(settings_path_for_profile(None, || None).is_err());
    }

    #[test]
    fn configuration_precedence_and_unavailable_build() {
        let resolve = |url, audience, file| {
            CloudSettings::resolve(
                url,
                audience,
                None,
                file,
                Some("https://official.example.test"),
                Some("official"),
            )
        };
        let built = resolve(None, None, None).unwrap();
        assert_eq!(built.audience, "official");
        assert_eq!(built.control_plane_url, "https://official.example.test");
        let file = CloudSettings {
            control_plane_url: "https://file.example.test".into(),
            audience: "file".into(),
            transfer_url: "https://relay.example.test".into(),
        };
        let settings = resolve(
            Some("http://127.0.0.1:9000".into()),
            None,
            Some(file.clone()),
        )
        .unwrap();
        assert_eq!(settings.audience, "file");
        assert_eq!(settings.control_plane_url, "http://127.0.0.1:9000");
        let settings = resolve(None, Some("env".into()), Some(file)).unwrap();
        assert_eq!(settings.audience, "env");
        assert_eq!(settings.control_plane_url, "https://file.example.test");
        assert!(CloudSettings::resolve(None, None, None, None, None, None).is_err());
        assert!(CloudSettings::resolve(None, None, None, None, Some(""), Some("")).is_err());
    }

    #[test]
    fn audience_precedence_is_scoped_to_the_resolved_origin() {
        let resolve = |built_url, built_audience, audience| {
            CloudSettings::resolve(
                None,
                audience,
                None,
                Some(test_settings()),
                built_url,
                built_audience,
            )
            .unwrap()
            .audience
        };
        let same = Some("https://CLOUD.example.test:443");
        assert_eq!(resolve(same, Some("built"), None), "built");
        assert_eq!(resolve(same, Some("built"), Some("env".into())), "env");
        assert_eq!(resolve(same, None, None), "test");
        assert_eq!(resolve(same, Some(" "), None), "test");
        assert_eq!(resolve(None, None, None), "test");
        for other in [
            "https://other.example.test",
            "https://cloud.example.test:8443",
            "invalid",
        ] {
            assert_eq!(resolve(Some(other), Some("built"), None), "test");
        }
    }

    #[test]
    fn only_access_login_redirects_with_a_hex_application_id_are_accepted() {
        let kid = "aB09".repeat(16);
        let login = "https://TEAM.cloudflareaccess.com/cdn-cgi/access/login";
        assert_eq!(
            access_login_audience(&format!("{login}?kid={kid}")),
            Some(kid.clone())
        );
        for invalid in [
            format!("{login}?kid={kid}0"),
            format!("{login}?kid={}z", &kid[..63]),
            format!("{login}?other={kid}"),
            format!("{login}extra?kid={kid}"),
            format!("http://team.cloudflareaccess.com/cdn-cgi/access/login?kid={kid}"),
            format!("https://fakecloudflareaccess.com/cdn-cgi/access/login?kid={kid}"),
            format!(
                "https://team.cloudflareaccess.com.example.test/cdn-cgi/access/login?kid={kid}"
            ),
        ] {
            assert_eq!(access_login_audience(&invalid), None);
        }
    }

    #[tokio::test]
    async fn sign_in_repairs_only_verified_access_redirects_and_reuses_the_audience() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let dir = tempfile::tempdir().unwrap();
        let path = settings_path_for_profile(Some(dir.path().into()), || panic!()).unwrap();
        let kid = "ab12".repeat(16);
        for (status, host, accepted) in [
            (200, "team.cloudflareaccess.com", false),
            (302, "other.example.test", false),
            (302, "team.cloudflareaccess.com", true),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let location = format!(
                "https://{host}/cdn-cgi/access/login/cloud.example.test?kid={kid}&redirect_url=%2F"
            );
            let edge = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut lines = BufReader::new(&mut socket).lines();
                assert_eq!(lines.next_line().await.unwrap().unwrap(), "GET / HTTP/1.1");
                while let Some(line) = lines.next_line().await.unwrap() {
                    if line.is_empty() {
                        break;
                    }
                    let header = line.to_ascii_lowercase();
                    assert!(!header.starts_with("authorization:"));
                    assert!(!header.starts_with("cookie:"));
                    assert!(!header.starts_with("cf-access-"));
                }
                let reply = format!(
                    "HTTP/1.1 {status} Test\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n"
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            });
            let file = CloudSettings {
                control_plane_url: format!("{origin}/"),
                audience: "file".into(),
                transfer_url: format!("{origin}/relay"),
            };
            let original = serde_json::to_vec(&file).unwrap();
            std::fs::write(&path, &original).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
            let resolve = |audience| {
                CloudSettings::resolve(
                    Some(origin.clone()),
                    audience,
                    None,
                    Some(file.clone()),
                    Some(&origin),
                    Some("built"),
                )
                .unwrap()
            };
            let page = start_sign_in_with(&path, resolve(None), true)
                .await
                .unwrap()
                .unwrap();
            cancel_sign_in().await;
            edge.await.unwrap();
            let expected = if accepted { kid.as_str() } else { "built" };
            let browser = Url::parse(&page).unwrap();
            assert_eq!(browser.path(), "/cdn-cgi/access/cli");
            let query = browser.query_pairs().collect::<HashMap<_, _>>();
            assert_eq!(query["aud"], expected);
            let redirect = Url::parse(&query["redirect_url"]).unwrap();
            assert!(redirect
                .query_pairs()
                .any(|(k, v)| k == "aud" && v == expected));
            let saved = std::fs::read(&path).unwrap();
            if accepted {
                let repaired: CloudSettings = serde_json::from_slice(&saved).unwrap();
                assert_eq!(repaired.control_plane_url, file.control_plane_url);
                assert_eq!(repaired.transfer_url, file.transfer_url);
                assert_eq!(repaired.audience, kid);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
                }
            } else {
                assert_eq!(saved, original);
            }
            let reloaded = resolve(None);
            assert_eq!(reloaded.audience, expected);
            assert_eq!(resolve(Some("env".into())).audience, "env");
            let payload =
                URL_SAFE_NO_PAD.encode(format!(r#"{{"aud":"{expected}","exp":{}}}"#, u64::MAX));
            valid_token(&format!("header.{payload}.sig"), &reloaded.audience).unwrap();
            discovered_audience().lock().unwrap().remove(&origin);
        }
    }

    #[tokio::test]
    async fn verification_sends_client_token_and_distinguishes_edge_from_outage() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for (status, expected) in [
            (200, None),
            (403, Some(SignInError::NotAllowed)),
            (302, Some(SignInError::NotAllowed)),
            (503, Some(SignInError::Unreachable)),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let edge = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 4096];
                let n = socket.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..n]).to_lowercase();
                assert!(request.contains("cf-access-token: application-token\r\n"));
                assert!(!request.contains("cf-access-jwt-assertion"));
                socket.write_all(format!("HTTP/1.1 {status} Test\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
            });
            let settings = CloudSettings {
                control_plane_url: format!("http://{address}"),
                audience: "app".into(),
                transfer_url: "https://example.test".into(),
            };
            let result = verify_access(&settings, "application-token").await;
            assert_eq!(result.err().as_ref().map(SignInError::of), expected);
            edge.await.unwrap();
        }
    }
    #[test]
    fn sign_in_errors_survive_context_and_reach_the_desktop_as_codes() {
        let wrapped = Err::<(), _>(SignInError::NotAllowed)
            .context("while verifying")
            .unwrap_err();
        assert_eq!(SignInError::of(&wrapped), SignInError::NotAllowed);
        let as_context = Err::<(), _>(std::io::Error::other("refused"))
            .context(SignInError::Unreachable)
            .unwrap_err();
        assert_eq!(SignInError::of(&as_context), SignInError::Unreachable);
        assert_eq!(
            SignInError::of(&anyhow::anyhow!("keychain locked")),
            SignInError::Failed
        );
        assert_eq!(
            serde_json::to_value(SignInError::TimedOut).unwrap(),
            "timed_out"
        );
    }
    #[test]
    fn email_comes_from_application_token() {
        let token = format!(
            "e30.{}.sig",
            URL_SAFE_NO_PAD.encode(br#"{"email":"user@example.test"}"#)
        );
        assert_eq!(token_email(&token).as_deref(), Some("user@example.test"));
        assert_eq!(token_email("bad"), None);
    }
    #[test]
    fn accepts_only_secure_or_loopback_urls() {
        for url in ["https://example.test", "http://127.0.0.1:9999"] {
            assert!(validate_url(url).is_ok());
        }
        for url in [
            "http://example.test",
            "https://user:secret@example.test",
            "file:///tmp/x",
            "https://example.test?token=x",
        ] {
            assert!(validate_url(url).is_err());
        }
    }
    #[test]
    fn expiry_and_audience_are_checked() {
        let token = |exp, aud| {
            format!(
                "e30.{}.signature",
                URL_SAFE_NO_PAD.encode(
                    serde_json::to_vec(&serde_json::json!({"exp": exp, "aud": [aud]})).unwrap()
                )
            )
        };
        assert!(valid_token(&token(u64::MAX, "app"), "app").is_ok());
        assert!(valid_token(&token(0, "app"), "app").is_err());
        assert!(valid_token(&token(u64::MAX, "other"), "app").is_err());
    }
}
