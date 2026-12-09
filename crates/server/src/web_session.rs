//! Short-lived browser handoffs and process-lifetime browser sessions.
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    http::{header, HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use uuid::Uuid;

use crate::asset_roots::AssetRoot;

const HANDOFF_TTL: Duration = Duration::from_secs(60);
const COOKIE: &str = "chro_session";
/// Bound memory even if a local owner repeatedly requests URLs.
const MAX_HANDOFFS: usize = 128;
const MAX_SESSIONS: usize = 128;
/// A session previews one root per open preview pane; the oldest grant is
/// dropped first.
const MAX_PREVIEWS_PER_SESSION: usize = 64;

#[derive(Clone, Default)]
pub(crate) struct BrowserSessions(Arc<Mutex<Tokens>>);

#[derive(Default)]
struct Tokens {
    handoffs: Vec<(String, Instant)>,
    sessions: Vec<Session>,
    next_id: u64,
}

struct Session {
    id: u64,
    cookie: String,
    /// Capability prefixes (`/rpc/preview/<capability>/`) for sandboxed
    /// preview frames, which carry no cookie. They live and die with this
    /// session.
    previews: Vec<(String, AssetRoot)>,
}

/// The browser session that authenticated a request.
#[derive(Clone)]
pub(crate) struct BrowserSession {
    sessions: BrowserSessions,
    id: u64,
}

fn random_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

impl BrowserSessions {
    fn tokens(&self) -> std::sync::MutexGuard<'_, Tokens> {
        self.0.lock().expect("browser token lock poisoned")
    }

    pub(crate) fn mint(&self) -> String {
        let mut tokens = self.tokens();
        tokens
            .handoffs
            .retain(|(_, deadline)| *deadline > Instant::now());
        if tokens.handoffs.len() >= MAX_HANDOFFS {
            tokens.handoffs.remove(0);
        }
        let token = random_token();
        tokens
            .handoffs
            .push((token.clone(), Instant::now() + HANDOFF_TTL));
        token
    }

    pub(crate) fn exchange(&self, token: &str, secure: bool) -> Response {
        let mut tokens = self.tokens();
        let now = Instant::now();
        let index = tokens.handoffs.iter().position(|(expected, deadline)| {
            crate::auth::constant_time_eq(token.as_bytes(), expected.as_bytes()) && *deadline > now
        });
        let Some(index) = index else {
            return (
                StatusCode::UNAUTHORIZED,
                "Invalid or expired browser handoff",
            )
                .into_response();
        };
        tokens.handoffs.remove(index);
        let cookie_value = random_token();
        if tokens.sessions.len() >= MAX_SESSIONS {
            tokens.sessions.remove(0);
        }
        let id = tokens.next_id;
        tokens.next_id += 1;
        tokens.sessions.push(Session {
            id,
            cookie: cookie_value.clone(),
            previews: Vec::new(),
        });
        let cookie = format!(
            "{COOKIE}={cookie_value}; HttpOnly; SameSite=Strict; Path=/{}",
            if secure { "; Secure" } else { "" }
        );
        (
            StatusCode::SEE_OTHER,
            [
                (header::SET_COOKIE, cookie),
                (header::LOCATION, "/".into()),
                (header::CACHE_CONTROL, "no-store".into()),
                (header::REFERRER_POLICY, "no-referrer".into()),
            ],
        )
            .into_response()
    }

    /// The live session named by the request's cookie, if any.
    pub(crate) fn authenticate(&self, headers: &HeaderMap) -> Option<BrowserSession> {
        let tokens = self.tokens();
        let id = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|cookies| cookies.split(';'))
            .filter_map(|v| v.trim().split_once('='))
            .filter(|(name, _)| *name == COOKIE)
            .find_map(|(_, value)| {
                tokens
                    .sessions
                    .iter()
                    .find(|session| {
                        crate::auth::constant_time_eq(value.as_bytes(), session.cookie.as_bytes())
                    })
                    .map(|session| session.id)
            })?;
        Some(BrowserSession {
            sessions: self.clone(),
            id,
        })
    }

    /// The asset root a preview capability grants, while its session lives.
    pub(crate) fn preview_root(&self, capability: &str) -> Option<AssetRoot> {
        let tokens = self.tokens();
        tokens
            .sessions
            .iter()
            .flat_map(|session| &session.previews)
            .find(|(granted, _)| {
                crate::auth::constant_time_eq(capability.as_bytes(), granted.as_bytes())
            })
            .map(|(_, root)| root.clone())
    }
}

impl BrowserSession {
    /// The capability for previewing `root` in this session; the same root
    /// keeps its capability, so reopening a preview does not grow the list.
    /// `None` when the session was evicted after it authenticated the request.
    pub(crate) fn grant_preview(&self, root: AssetRoot) -> Option<String> {
        let mut tokens = self.sessions.tokens();
        let session = tokens
            .sessions
            .iter_mut()
            .find(|session| session.id == self.id)?;
        if let Some((capability, _)) = session.previews.iter().find(|(_, held)| *held == root) {
            return Some(capability.clone());
        }
        if session.previews.len() >= MAX_PREVIEWS_PER_SESSION {
            session.previews.remove(0);
        }
        let capability = random_token();
        session.previews.push((capability.clone(), root));
        Some(capability)
    }
}

/// Explicit public origin for a TLS-terminating proxy; forwarded headers are untrusted.
pub(crate) fn configured_origin() -> anyhow::Result<Option<String>> {
    let Some(value) = std::env::var_os("CHRO_WEB_ORIGIN") else {
        return Ok(None);
    };
    let value = value
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("CHRO_WEB_ORIGIN must be UTF-8"))?;
    let url = reqwest::Url::parse(value)?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none(),
        "CHRO_WEB_ORIGIN must be an HTTP(S) origin without credentials, path, query or fragment"
    );
    Ok(Some(url.origin().ascii_serialization()))
}

/// Cookie credentials must never inherit the broader native renderer CORS allowlist.
pub(crate) fn same_origin(headers: &HeaderMap, method: &Method, expected_origin: &str) -> bool {
    let sensitive = !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
        || headers.contains_key(header::UPGRADE);
    if !sensitive {
        return true;
    }
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    origin == expected_origin
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tls_cookie_is_secure_and_invalid_handoff_does_not_consume_valid_one() {
        let sessions = BrowserSessions::default();
        let token = sessions.mint();
        assert_eq!(
            sessions.exchange("invalid", true).status(),
            StatusCode::UNAUTHORIZED
        );
        let response = sessions.exchange(&token, true);
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert!(response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("; Secure"));
        assert_eq!(
            sessions.exchange(&token, true).status(),
            StatusCode::UNAUTHORIZED
        );
    }

    fn session(sessions: &BrowserSessions) -> BrowserSession {
        let response = sessions.exchange(&sessions.mint(), false);
        let cookie = response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, cookie.parse().unwrap());
        sessions.authenticate(&headers).unwrap()
    }

    #[test]
    fn preview_capabilities_are_per_session_per_root_and_die_with_the_session() {
        let sessions = BrowserSessions::default();
        let first = session(&sessions);
        let second = session(&sessions);
        let project = AssetRoot::Project("p".into());
        let run = AssetRoot::TaskRun("r".into());
        let capability = first.grant_preview(project.clone()).unwrap();
        assert_eq!(first.grant_preview(project.clone()).unwrap(), capability);
        assert_ne!(first.grant_preview(run.clone()).unwrap(), capability);
        assert_ne!(second.grant_preview(project.clone()).unwrap(), capability);
        assert_eq!(sessions.preview_root(&capability), Some(project));
        assert_eq!(sessions.preview_root("unknown"), None);
        for _ in 0..MAX_SESSIONS - 1 {
            session(&sessions);
        }
        assert_eq!(sessions.preview_root(&capability), None);
        assert!(first.grant_preview(run).is_none());
    }

    #[test]
    fn preview_grants_per_session_are_bounded_oldest_first() {
        let sessions = BrowserSessions::default();
        let browser = session(&sessions);
        let oldest = browser
            .grant_preview(AssetRoot::Project("0".into()))
            .unwrap();
        for index in 1..=MAX_PREVIEWS_PER_SESSION {
            browser.grant_preview(AssetRoot::Project(index.to_string()));
        }
        assert_eq!(sessions.preview_root(&oldest), None);
        assert_eq!(
            sessions.tokens().sessions[0].previews.len(),
            MAX_PREVIEWS_PER_SESSION
        );
    }

    #[test]
    fn expired_token_cannot_be_exchanged() {
        let sessions = BrowserSessions::default();
        let token = sessions.mint();
        sessions.0.lock().unwrap().handoffs[0].1 = Instant::now() - Duration::from_secs(1);
        assert_eq!(
            sessions.exchange(&token, false).status(),
            StatusCode::UNAUTHORIZED
        );
    }
}
