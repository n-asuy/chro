use std::sync::Arc;

use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};

use crate::asset_roots::AssetRoot;

const PREVIEW_COOKIE_PREFIX: &str = "chro_preview_";
/// Path prefix of the browser client's preview capabilities.
pub(crate) const PREVIEW_PREFIX: &str = "/rpc/preview/";

#[derive(Clone)]
pub(crate) struct AccessToken {
    pub(crate) browser: crate::web_session::BrowserSessions,
    pub(crate) public_origin: Option<Arc<str>>,
    authorization: Arc<[u8]>,
    preview_cookie_name: Arc<str>,
    preview_cookie_value: Arc<[u8]>,
}

impl AccessToken {
    /// Accepts the owner token `runtime.json` publishes, and nothing else.
    pub(crate) fn load(owner_token: &str) -> anyhow::Result<Self> {
        let mut access = Self::from_parts(format!("Bearer {owner_token}"), owner_token);
        access.public_origin = crate::web_session::configured_origin()?.map(Arc::from);
        Ok(access)
    }

    fn from_parts(authorization: impl Into<String>, token: &str) -> Self {
        let hash = token
            .as_bytes()
            .iter()
            .fold(0xcbf29ce484222325_u64, |hash, byte| {
                (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
            });
        let cookie_value = token
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        Self {
            browser: Default::default(),
            public_origin: None,
            authorization: Arc::from(authorization.into().into_bytes()),
            preview_cookie_name: Arc::from(format!("{PREVIEW_COOKIE_PREFIX}{hash:016x}")),
            preview_cookie_value: Arc::from(cookie_value.into_bytes()),
        }
    }
}

pub(crate) async fn enforce(
    State((expected, state)): State<(AccessToken, crate::AppState)>,
    mut request: Request,
    next: Next,
) -> Response {
    // Preflight carries no credential. Strict Origin/CORS validation still
    // guards it; every actual HTTP and WebSocket request is authenticated.
    if request.method() == Method::OPTIONS {
        return next.run(request).await;
    }
    let scheme = request.uri().scheme_str().unwrap_or("http");
    let request_origin = format!(
        "{scheme}://{}",
        request
            .headers()
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    );
    let origin = expected.public_origin.as_deref().unwrap_or(&request_origin);
    if request.uri().path() == "/auth/handoff" && request.method() == Method::GET {
        let token = form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
            .find(|(key, _)| key == "token")
            .map(|(_, value)| value.into_owned())
            .unwrap_or_default();
        return expected
            .browser
            .exchange(&token, origin.starts_with("https://"));
    }
    // A sandboxed preview frame has an opaque origin and sends no cookie;
    // the capability in its path is its only credential, and it reads.
    if let Some(capability) = preview_capability(request.uri().path()) {
        if !matches!(*request.method(), Method::GET | Method::HEAD) {
            return (
                StatusCode::METHOD_NOT_ALLOWED,
                [(header::ALLOW, "GET, HEAD")],
            )
                .into_response();
        }
        let Some(root) = expected.browser.preview_root(capability) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        request.extensions_mut().insert(root);
        return next.run(request).await;
    }
    let mut asset_root = AssetRoot::from_asset_path(request.uri().path());
    if let Some(AssetRoot::Workspace(encoded_root)) = &asset_root {
        if crate::asset_roots::registered_asset_root(&state, encoded_root)
            .await
            .is_err()
        {
            asset_root = None;
        }
    }
    let header_authorized = request
        .headers()
        .get(header::AUTHORIZATION)
        .is_some_and(|provided| constant_time_eq(provided.as_bytes(), &expected.authorization));
    let browser_session = expected.browser.authenticate(request.headers());
    if browser_session.is_some()
        && !header_authorized
        && !crate::web_session::same_origin(request.headers(), request.method(), origin)
    {
        return (
            StatusCode::FORBIDDEN,
            "Same-origin browser request required",
        )
            .into_response();
    }
    if request.uri().path() == "/auth/handoff" && request.method() == Method::POST {
        return if header_authorized {
            (
                [(header::CACHE_CONTROL, "no-store")],
                axum::Json(serde_json::json!({"token": expected.browser.mint(), "expires_in": 60})),
            )
                .into_response()
        } else {
            (StatusCode::UNAUTHORIZED, "Owner bearer required").into_response()
        };
    }
    let cookie_authorized = matches!(*request.method(), Method::GET | Method::HEAD)
        && asset_root.is_some()
        && preview_cookie_authorized(request.headers(), &expected);
    if !header_authorized && !cookie_authorized && browser_session.is_none() {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            "Authentication required",
        )
            .into_response();
    }
    if let Some(session) = browser_session {
        request.extensions_mut().insert(session);
    }
    let mut response = next.run(request).await;
    if header_authorized && response.status().is_success() {
        if let Some(root) = asset_root {
            let cookie = format!(
                "{}={}; Path={}; HttpOnly; SameSite=Strict",
                expected.preview_cookie_name,
                String::from_utf8_lossy(&expected.preview_cookie_value),
                root.url_prefix()
            );
            if let Ok(cookie) = cookie.parse() {
                response.headers_mut().append(header::SET_COOKIE, cookie);
            }
        }
    }
    response
}

/// The capability segment of `/rpc/preview/<capability>/<path>`.
pub(crate) fn preview_capability(path: &str) -> Option<&str> {
    path.strip_prefix(PREVIEW_PREFIX)?
        .split_once('/')
        .map(|(capability, _)| capability)
        .filter(|capability| !capability.is_empty())
}

fn preview_cookie_authorized(headers: &HeaderMap, expected: &AccessToken) -> bool {
    headers.get_all(header::COOKIE).iter().any(|header| {
        header.to_str().ok().is_some_and(|cookies| {
            cookies.split(';').any(|cookie| {
                let Some((name, value)) = cookie.trim().split_once('=') else {
                    return false;
                };
                name == expected.preview_cookie_name.as_ref()
                    && constant_time_eq(value.as_bytes(), &expected.preview_cookie_value)
            })
        })
    })
}

pub(crate) fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    bool::from(left.ct_eq(right))
}

#[cfg(test)]
mod tests {
    use axum::http::{header, HeaderMap, HeaderValue};

    use super::{constant_time_eq, preview_capability, preview_cookie_authorized, AccessToken};

    #[test]
    fn token_comparison_rejects_length_and_content_changes() {
        assert!(constant_time_eq(b"Bearer secret", b"Bearer secret"));
        assert!(!constant_time_eq(b"Bearer secret", b"Bearer change"));
        assert!(!constant_time_eq(b"Bearer secret", b"Bearer sec"));
    }

    #[test]
    fn preview_capability_is_the_first_segment_under_the_preview_prefix() {
        assert_eq!(
            preview_capability("/rpc/preview/abc/docs/index.html"),
            Some("abc")
        );
        assert_eq!(preview_capability("/rpc/preview/abc/"), Some("abc"));
        assert_eq!(preview_capability("/rpc/preview/abc"), None);
        assert_eq!(preview_capability("/rpc/preview//index.html"), None);
        assert_eq!(preview_capability("/rpc/preview"), None);
        assert_eq!(preview_capability("/rpc/projects/p/asset/x"), None);
    }

    #[test]
    fn preview_cookie_matches_only_its_own_name_and_value() {
        let token = AccessToken::from_parts(
            "Bearer 01234567890123456789012345678901",
            "01234567890123456789012345678901",
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!(
                "other=value; {}={}",
                token.preview_cookie_name,
                String::from_utf8_lossy(&token.preview_cookie_value)
            ))
            .unwrap(),
        );
        assert!(preview_cookie_authorized(&headers, &token));
        headers.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("{}=wrong", token.preview_cookie_name)).unwrap(),
        );
        assert!(!preview_cookie_authorized(&headers, &token));
    }
}
