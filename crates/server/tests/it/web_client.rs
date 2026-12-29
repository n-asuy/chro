//! Browser credentials exercised against an isolated real server and socket.
use super::support::{Server, Workspace};
use futures::StreamExt;
use reqwest::{header, StatusCode};
use server_contract::WEB_PROTOCOL;
use sha2::{Digest, Sha256};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Error};

const APP_JS: &[u8] = b"console.log('identity');";
const APP_JS_BR: &[u8] = b"brotli variant";
const APP_JS_GZ: &[u8] = b"gzip variant";

struct Browser {
    _directory: tempfile::TempDir,
    _server: Server,
    url: String,
    owner: String,
    client: reqwest::Client,
    project: db::models::ProjectRecord,
    checkout: std::path::PathBuf,
}
impl Browser {
    async fn new() -> Self {
        Self::with_protocol(WEB_PROTOCOL).await
    }
    /// The server reads `build.json` once at startup, so the bundle is
    /// written before the process starts.
    async fn with_protocol(protocol: &str) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let web = directory.path().join("web");
        std::fs::create_dir(&web).unwrap();
        std::fs::write(
            web.join("index.html"),
            "<!doctype html><title>Browser test</title>",
        )
        .unwrap();
        std::fs::write(web.join("test.wasm"), b"\0asm\x01\0\0\0").unwrap();
        // A precompressed asset: the variants differ in bytes, so each
        // response shows which one was chosen.
        std::fs::write(web.join("app.js"), APP_JS).unwrap();
        std::fs::write(web.join("app.js.br"), APP_JS_BR).unwrap();
        std::fs::write(web.join("app.js.gz"), APP_JS_GZ).unwrap();
        std::fs::write(
            web.join("build.json"),
            serde_json::json!({"version": "test", "protocol": protocol, "rustc": "test"})
                .to_string(),
        )
        .unwrap();
        let Workspace {
            server,
            runtime,
            project,
            checkout,
            ..
        } = Workspace::new(directory.path(), "Browser fixture").await;
        Self {
            _directory: directory,
            _server: server,
            url: runtime.url,
            owner: runtime.owner_token,
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            project,
            checkout,
        }
    }
    async fn mint(&self) -> String {
        let value: serde_json::Value = self
            .client
            .post(format!("{}/auth/handoff", self.url))
            .bearer_auth(&self.owner)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        value["token"].as_str().unwrap().to_owned()
    }
    async fn exchange(&self, token: &str) -> reqwest::Response {
        self.client
            .get(format!("{}/auth/handoff?token={token}", self.url))
            .send()
            .await
            .unwrap()
    }
    async fn cookie(&self) -> String {
        let response = self.exchange(&self.mint().await).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers()[header::LOCATION], "/");
        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
        for attribute in ["HttpOnly", "SameSite=Strict", "Path=/"] {
            assert!(cookie.contains(attribute));
        }
        cookie.split(';').next().unwrap().into()
    }
    fn project_assets(&self) -> String {
        format!("/rpc/projects/{}/asset/", self.project.id)
    }
    /// What the web client sends before it points a sandboxed frame at a
    /// preview: a same-origin cookie request naming the asset root.
    async fn grant_preview(&self, cookie: &str, asset_path: &str) -> reqwest::Response {
        self.client
            .post(format!("{}/rpc/preview", self.url))
            .header(header::COOKIE, cookie)
            .header(header::ORIGIN, &self.url)
            .json(&serde_json::json!({ "asset_path": asset_path }))
            .send()
            .await
            .unwrap()
    }
    async fn preview_prefix(&self, cookie: &str) -> String {
        let response = self.grant_preview(cookie, &self.project_assets()).await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: serde_json::Value = response.json().await.unwrap();
        let prefix = value["prefix"].as_str().unwrap().to_owned();
        assert!(prefix.starts_with("/rpc/preview/") && prefix.ends_with('/'));
        prefix
    }
}

#[tokio::test]
async fn handoff_success_and_reuse_rejection() {
    let browser = Browser::new().await;
    let token = browser.mint().await;
    assert_eq!(
        browser.exchange(&token).await.status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        browser.exchange(&token).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let concurrent = browser.mint().await;
    let (first, second) =
        tokio::join!(browser.exchange(&concurrent), browser.exchange(&concurrent));
    let mut statuses = [first.status().as_u16(), second.status().as_u16()];
    statuses.sort();
    assert_eq!(statuses, [303, 401]);
    assert_eq!(
        browser.exchange("wrong").await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        browser
            .client
            .post(format!("{}/auth/handoff", browser.url))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn handoff_expires_after_sixty_seconds() {
    let browser = Browser::new().await;
    let token = browser.mint().await;
    tokio::time::sleep(std::time::Duration::from_secs(61)).await;
    assert_eq!(
        browser.exchange(&token).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn cookie_authenticates_http_and_bundle_has_isolation_headers_and_wasm_mime() {
    let browser = Browser::new().await;
    let cookie = browser.cookie().await;
    for path in ["/", "/test.wasm"] {
        let response = browser
            .client
            .get(format!("{}{path}", browser.url))
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()["cross-origin-opener-policy"],
            "same-origin"
        );
        assert_eq!(
            response.headers()["cross-origin-embedder-policy"],
            "require-corp"
        );
        assert_eq!(
            response.headers()["cross-origin-resource-policy"],
            "same-origin"
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
        if path.ends_with("wasm") {
            assert_eq!(response.headers()[header::CONTENT_TYPE], "application/wasm");
        }
    }
    // The same protected API works with either credential.
    let path = format!("{}/health", browser.url);
    let bearer = browser
        .client
        .get(&path)
        .bearer_auth(&browser.owner)
        .send()
        .await
        .unwrap();
    let session = browser
        .client
        .get(&path)
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(session.status(), bearer.status());
    assert_ne!(session.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        browser.client.get(&path).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn cookie_websocket_connects_and_cross_origin_is_rejected() {
    let browser = Browser::new().await;
    let cookie = browser.cookie().await;
    let url = format!(
        "{}/streams/session-list",
        browser.url.replace("http://", "ws://")
    );
    let mut request = url.clone().into_client_request().unwrap();
    request
        .headers_mut()
        .insert("cookie", cookie.parse().unwrap());
    request
        .headers_mut()
        .insert("origin", browser.url.parse().unwrap());
    let (mut socket, response) = tokio_tungstenite::connect_async(request).await.unwrap();
    assert_eq!(response.status().as_u16(), 101);
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(10), socket.next())
            .await
            .unwrap()
            .unwrap()
            .is_ok()
    );
    socket.close(None).await.unwrap();
    for origin in [
        Some("https://evil.example"),
        Some("http://localhost:3400"),
        None,
    ] {
        let mut request = url.clone().into_client_request().unwrap();
        request
            .headers_mut()
            .insert("cookie", cookie.parse().unwrap());
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("origin", origin.parse().unwrap());
        }
        match tokio_tungstenite::connect_async(request).await.unwrap_err() {
            Error::Http(response) => assert_eq!(response.status().as_u16(), 403),
            error => panic!("unexpected websocket error: {error}"),
        }
    }
}

#[tokio::test]
async fn cookie_writes_require_same_origin_even_for_native_allowlisted_origins() {
    let browser = Browser::new().await;
    let cookie = browser.cookie().await;
    for origin in [
        Some("https://evil.example"),
        Some("http://localhost:3400"),
        None,
    ] {
        let mut request = browser
            .client
            .post(format!("{}/rpc/unknown-write", browser.url))
            .header(header::COOKIE, &cookie);
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        assert_eq!(
            request.send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let response = browser
        .client
        .post(format!("{}/rpc/unknown-write", browser.url))
        .header(header::COOKIE, cookie)
        .header(header::ORIGIN, &browser.url)
        .send()
        .await
        .unwrap();
    assert_ne!(response.status(), StatusCode::FORBIDDEN);
    assert_ne!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn web_command_prints_a_working_handoff_for_its_selected_runtime() {
    let browser = Browser::new().await;
    let output = process::std_command(env!("CARGO_BIN_EXE_chro-server"))
        .args(["web", "--print-url", "--json"])
        .env_remove("CHRO_API_URL")
        .env_remove("CHRO_API_TOKEN")
        .env(
            "CHRO_RUNTIME_FILE",
            browser._directory.path().join("runtime.json"),
        )
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let url = result["result"]["url"].as_str().unwrap();
    assert!(url.starts_with(&format!("{}/auth/handoff?token=", browser.url)));
    let response = browser.client.get(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn mismatched_build_json_answers_503_and_the_api_keeps_working() {
    let browser = Browser::with_protocol("older-wire-revision").await;
    let cookie = browser.cookie().await;
    for path in ["/", "/index.html", "/test.wasm"] {
        let response = browser
            .client
            .get(format!("{}{path}", browser.url))
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
        let body = response.text().await.unwrap();
        assert!(body.contains("older-wire-revision"), "{body}");
        assert!(body.contains(WEB_PROTOCOL), "{body}");
    }
    let health = browser
        .client
        .get(format!("{}/health", browser.url))
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap();
    assert!(health.status().is_success());
}

#[tokio::test]
async fn preview_capability_serves_only_its_root_read_only_with_isolation_headers() {
    let browser = Browser::new().await;
    std::fs::write(browser.checkout.join("style.css"), "body { color: red }").unwrap();
    std::fs::write(
        browser.checkout.join("index.html"),
        "<html><body>preview</body></html>",
    )
    .unwrap();
    let outside = browser._directory.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, browser.checkout.join("escape")).unwrap();
    let cookie = browser.cookie().await;

    // Only a browser session can hold a capability, and only for a root the
    // app has opened.
    let bearer_only = browser
        .client
        .post(format!("{}/rpc/preview", browser.url))
        .bearer_auth(&browser.owner)
        .json(&serde_json::json!({ "asset_path": browser.project_assets() }))
        .send()
        .await
        .unwrap();
    assert_eq!(bearer_only.status(), StatusCode::FORBIDDEN);
    let unregistered = {
        use base64::Engine as _;
        format!(
            "/rpc/filesystem/workspace-asset/{}/",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(outside.to_str().unwrap())
        )
    };
    assert_eq!(
        browser.grant_preview(&cookie, &unregistered).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        browser
            .grant_preview(&cookie, "/rpc/projects/x/files")
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );

    let prefix = browser.preview_prefix(&cookie).await;
    assert_eq!(browser.preview_prefix(&cookie).await, prefix);

    // The capability is the credential: an opaque-origin frame sends no cookie.
    for (path, body) in [
        ("style.css", "body { color: red }"),
        ("index.html", "<html><body>preview</body></html>"),
    ] {
        let response = browser
            .client
            .get(format!("{}{prefix}{path}", browser.url))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(
            response.headers()["cross-origin-embedder-policy"],
            "credentialless"
        );
        assert_eq!(
            response.headers()["cross-origin-resource-policy"],
            "cross-origin"
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
        assert!(response.headers().get(header::SET_COOKIE).is_none());
        assert_eq!(response.text().await.unwrap(), body);
    }
    let bridged = browser
        .client
        .get(format!(
            "{}{prefix}index.html?preview_bridge=1",
            browser.url
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(bridged.contains("chro:preview-link"));

    for path in [
        "../outside/secret.txt",
        "%2e%2e/outside/secret.txt",
        "%2e%2e%2foutside%2fsecret.txt",
        "%252e%252e/outside/secret.txt",
        "escape/secret.txt",
        "missing.txt",
    ] {
        let response = browser
            .client
            .get(format!("{}{prefix}{path}", browser.url))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert!(!response.text().await.unwrap().contains("secret"));
    }
    let forged = prefix.replace("/rpc/preview/", "/rpc/preview/0");
    assert_eq!(
        browser
            .client
            .get(format!("{}{forged}style.css", browser.url))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );

    // Read only, whatever credential rides along.
    for method in [
        reqwest::Method::POST,
        reqwest::Method::PUT,
        reqwest::Method::PATCH,
        reqwest::Method::DELETE,
    ] {
        for with_cookie in [false, true] {
            let mut request = browser
                .client
                .request(method.clone(), format!("{}{prefix}style.css", browser.url))
                .header(header::ORIGIN, &browser.url)
                .body("overwritten");
            if with_cookie {
                request = request.header(header::COOKIE, &cookie);
            }
            assert_eq!(
                request.send().await.unwrap().status(),
                StatusCode::METHOD_NOT_ALLOWED,
                "{method} cookie={with_cookie}"
            );
        }
    }
    assert_eq!(
        std::fs::read_to_string(browser.checkout.join("style.css")).unwrap(),
        "body { color: red }"
    );
}

/// A sandboxed preview frame has an opaque origin, so its `fetch()` and
/// module scripts arrive as CORS requests with `Origin: null`. The capability
/// in the path is the only credential, so the grant is public: `*`, never
/// credentials, read methods only.
#[tokio::test]
async fn preview_capability_answers_opaque_origin_reads_with_a_public_cors_grant() {
    let browser = Browser::new().await;
    std::fs::write(browser.checkout.join("data.json"), "{\"ok\":true}").unwrap();
    let cookie = browser.cookie().await;
    let prefix = browser.preview_prefix(&cookie).await;
    let asset = format!("{}{prefix}data.json", browser.url);
    let assert_public_grant = |response: &reqwest::Response, what: &str| {
        assert_eq!(
            response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "*",
            "{what}"
        );
        assert!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
                .is_none(),
            "{what}"
        );
        assert!(
            response.headers().get(header::SET_COOKIE).is_none(),
            "{what}"
        );
    };

    for method in [reqwest::Method::GET, reqwest::Method::HEAD] {
        let response = browser
            .client
            .request(method.clone(), &asset)
            .header(header::ORIGIN, "null")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{method}");
        assert_public_grant(&response, method.as_str());
        if method == reqwest::Method::GET {
            assert_eq!(response.text().await.unwrap(), "{\"ok\":true}");
        }
    }
    // The grant is the same for every reader, the app's own origin included,
    // so a cached response never carries another origin's grant.
    let same_origin = browser
        .client
        .get(&asset)
        .header(header::ORIGIN, &browser.url)
        .send()
        .await
        .unwrap();
    assert_eq!(same_origin.status(), StatusCode::OK);
    assert_public_grant(&same_origin, "same origin");

    for method in ["GET", "HEAD"] {
        let preflight = browser
            .client
            .request(reqwest::Method::OPTIONS, &asset)
            .header(header::ORIGIN, "null")
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, method)
            .send()
            .await
            .unwrap();
        assert!(preflight.status().is_success(), "preflight {method}");
        assert_public_grant(&preflight, method);
        let allowed = preflight.headers()[header::ACCESS_CONTROL_ALLOW_METHODS]
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(allowed, "GET, HEAD");
    }
    let write_preflight = browser
        .client
        .request(reqwest::Method::OPTIONS, &asset)
        .header(header::ORIGIN, "null")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "PUT")
        .send()
        .await
        .unwrap();
    assert_eq!(write_preflight.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert!(write_preflight
        .headers()
        .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .is_none());

    // Writes stay refused from an opaque origin too.
    for method in [
        reqwest::Method::POST,
        reqwest::Method::PUT,
        reqwest::Method::PATCH,
        reqwest::Method::DELETE,
    ] {
        let response = browser
            .client
            .request(method.clone(), &asset)
            .header(header::ORIGIN, "null")
            .body("overwritten")
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::METHOD_NOT_ALLOWED,
            "{method}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(browser.checkout.join("data.json")).unwrap(),
        "{\"ok\":true}"
    );
}

#[tokio::test]
async fn opaque_origin_is_still_refused_outside_preview_capabilities() {
    let browser = Browser::new().await;
    std::fs::write(browser.checkout.join("data.json"), "{}").unwrap();
    let cookie = browser.cookie().await;
    let prefix = browser.preview_prefix(&cookie).await;
    let capability = prefix.trim_end_matches('/').to_owned();
    for (method, path) in [
        (reqwest::Method::GET, "/health".to_owned()),
        (reqwest::Method::GET, "/".to_owned()),
        (
            reqwest::Method::GET,
            format!("{}data.json", browser.project_assets()),
        ),
        (reqwest::Method::POST, "/rpc/preview".to_owned()),
        // The bare capability without a path below it is not a preview path.
        (reqwest::Method::GET, capability),
    ] {
        for with_cookie in [false, true] {
            let mut request = browser
                .client
                .request(method.clone(), format!("{}{path}", browser.url))
                .header(header::ORIGIN, "null")
                .bearer_auth(&browser.owner);
            if with_cookie {
                request = request.header(header::COOKIE, &cookie);
            }
            let response = request.send().await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::FORBIDDEN,
                "{method} {path} cookie={with_cookie}"
            );
            assert!(response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none());
        }
        let preflight = browser
            .client
            .request(reqwest::Method::OPTIONS, format!("{}{path}", browser.url))
            .header(header::ORIGIN, "null")
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
            .send()
            .await
            .unwrap();
        assert_eq!(
            preflight.status(),
            StatusCode::FORBIDDEN,
            "preflight {path}"
        );
    }
}

#[tokio::test]
async fn preview_capability_dies_with_its_browser_session() {
    let browser = Browser::new().await;
    std::fs::write(browser.checkout.join("style.css"), "body {}").unwrap();
    let cookie = browser.cookie().await;
    let prefix = browser.preview_prefix(&cookie).await;
    let asset = format!("{}{prefix}style.css", browser.url);
    assert_eq!(
        browser.client.get(&asset).send().await.unwrap().status(),
        StatusCode::OK
    );
    // The server keeps at most 128 browser sessions; newer ones evict the
    // oldest, and its capabilities go with it.
    for _ in 0..128 {
        browser.cookie().await;
    }
    assert_eq!(
        browser
            .client
            .get(format!("{}/health", browser.url))
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        browser.client.get(&asset).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
}

/// Headless Chrome is located through `CHRO_TEST_CHROME`, then the usual
/// install paths. The test fails rather than skips when none exists, so a
/// missing browser can never read as a pass.
fn headless_chrome() -> std::path::PathBuf {
    if let Some(path) = std::env::var_os("CHRO_TEST_CHROME") {
        return path.into();
    }
    let candidates: &[&str] = if cfg!(target_os = "macos") {
        &[
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ]
    } else if cfg!(windows) {
        &[
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        ]
    } else {
        &[
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
        ]
    };
    candidates
        .iter()
        .map(std::path::PathBuf::from)
        .find(|path| path.exists())
        .expect("headless Chrome is required for this test; set CHRO_TEST_CHROME")
}

/// The top document is cross-origin isolated (COEP `require-corp`), so a
/// nested document loads only if it declares its own embedder policy. The
/// preview frame is sandboxed without `allow-same-origin`, so its module
/// import and `fetch()` are CORS requests from an opaque origin
/// (`Origin: null`) without the session cookie: they resolve through the
/// capability prefix alone and are readable only with a public CORS grant.
#[tokio::test]
async fn preview_frame_loads_inside_a_require_corp_page() {
    let browser = Browser::new().await;
    let preview = browser.checkout.join("preview");
    std::fs::create_dir(&preview).unwrap();
    std::fs::write(
        preview.join("index.html"),
        r#"<!doctype html><script type="module">
try {
  const { word } = await import('./word.js');
  const data = await (await fetch('data.json')).json();
  parent.postMessage(word === 'module' && data.word === 'fetched' ? 'preview-ready' : 'failed preview content', '*');
} catch (error) {
  parent.postMessage('failed preview ' + error, '*');
}
</script>"#,
    )
    .unwrap();
    std::fs::write(preview.join("word.js"), "export const word = 'module';").unwrap();
    std::fs::write(preview.join("data.json"), r#"{"word":"fetched"}"#).unwrap();
    // Bundle files are read per request; only build.json is read at startup.
    std::fs::write(
        browser._directory.path().join("web").join("index.html"),
        format!(
            r#"<!doctype html><html><head><title>pending</title></head><body><script>
addEventListener('message', (event) => {{
  if (event.source === frames[0]) document.title = String(event.data);
}});
fetch('/rpc/preview', {{
  method: 'POST',
  headers: {{ 'content-type': 'application/json' }},
  body: JSON.stringify({{ asset_path: '{assets}' }}),
}})
  .then((response) => response.json())
  .then(({{ prefix }}) => {{
    const frame = document.createElement('iframe');
    frame.sandbox = 'allow-scripts';
    frame.src = prefix + 'preview/index.html';
    document.body.append(frame);
  }})
  .catch((error) => {{ document.title = 'failed grant ' + error; }});
</script></body></html>"#,
            assets = browser.project_assets()
        ),
    )
    .unwrap();
    assert_preview_ready(&browser).await;
}

#[tokio::test]
async fn svg_preview_is_confined_and_embedded_images_are_inert() {
    let browser = Browser::new().await;
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">
<rect id="box" width="10" height="10" fill="red"/>
<a href="note.md"><text>note</text></a>
<script><![CDATA[
document.getElementById('box').setAttribute('fill', 'blue');
(async () => {
  const sibling = await (await fetch('note.md')).text();
  const api = await fetch('/rpc/projects').catch(() => null);
  const outside = await fetch('outside.txt');
  const ok = document.getElementById('box').getAttribute('fill') === 'blue' &&
    sibling.trim() === 'project' && !api?.ok && outside.status === 404;
  parent.postMessage(ok ? 'confined' : 'failed scope', '*');
})().catch(() => parent.postMessage('failed document', '*'));
]]></script></svg>"#;
    std::fs::write(browser.checkout.join("map.svg"), svg).unwrap();
    std::fs::write(browser._directory.path().join("outside.txt"), "outside").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        browser._directory.path().join("outside.txt"),
        browser.checkout.join("outside.txt"),
    )
    .unwrap();
    let page = r#"<!doctype html><title>pending</title><body><script>
(async () => {
  const grant = await fetch('/rpc/preview', {
    method: 'POST', headers: {'content-type':'application/json'},
    body: JSON.stringify({asset_path: ASSET_PATH})
  });
  const {prefix} = await grant.json();
  const frame = document.createElement('iframe');
  frame.sandbox = 'allow-scripts';
  const confined = new Promise((resolve, reject) => {
    addEventListener('message', event => {
      if (event.source !== frame.contentWindow || typeof event.data !== 'string') return;
      if (event.origin === 'null' && event.data === 'confined') resolve();
      else reject(Error(event.data));
    });
  });
  frame.src = prefix + 'map.svg?preview_bridge=1';
  document.body.append(frame);
  await confined;
  for (const url of IMAGE_PATHS) {
    const image = new Image();
    image.src = url;
    await image.decode();
    const ctx = document.createElement('canvas').getContext('2d');
    ctx.drawImage(image, 0, 0);
    if (ctx.getImageData(5, 5, 1, 1).data.join() !== '255,0,0,255') throw Error('image');
  }
  document.title = 'preview-ready';
})().catch(error => { document.title = 'failed ' + error; });
</script>"#;
    let conversation = format!(
        "/rpc/filesystem/workspace-binary-file?abs_path={}&relative_path=map.svg",
        form_urlencoded::byte_serialize(browser.checkout.to_str().unwrap().as_bytes())
            .collect::<String>()
    );
    let thumbnail = format!(
        "/rpc/projects/{}/binary-file?relative_path=map.svg",
        browser.project.id
    );
    let page = page
        .replace(
            "ASSET_PATH",
            &serde_json::json!(browser.project_assets()).to_string(),
        )
        .replace(
            "IMAGE_PATHS",
            &serde_json::json!([conversation, thumbnail]).to_string(),
        );
    std::fs::write(browser._directory.path().join("web/index.html"), page).unwrap();
    assert_preview_ready(&browser).await;
}

#[tokio::test]
async fn svg_fit_and_pinch_preserve_links_and_annotation_coordinates() {
    let browser = Browser::new().await;
    let svg = r#"<svg ATTRS xmlns="http://www.w3.org/2000/svg">
<a href="note.md"><rect id="box" x="500" y="350" width="100" height="80"/></a>
<script><![CDATA[
// Even at load, a sandboxed frame can report empty client rects. Measure
// on its first rendering opportunity after the preview registers its fit.
document.addEventListener('DOMContentLoaded', () => requestAnimationFrame(() => {
  const svg = document.querySelector('body > svg');
  const box = document.getElementById('box');
  const fail = reason => parent.postMessage('failed ' + reason, '*');
  const dispatch = (type, props) => window.dispatchEvent(
    Object.assign(new Event(type, {cancelable:true}), props));
  const click = () => box.dispatchEvent(new MouseEvent('click', {bubbles:true, cancelable:true}));
  const check = scale => {
    const r = svg.getBoundingClientRect();
    const {width, height} = svg.viewBox.baseVal;
    const fit = Math.min(innerWidth / width, innerHeight / height);
    if (Math.abs(r.width - width * fit * scale) > 0.1 ||
        Math.abs(r.height - height * fit * scale) > 0.1 ||
        (scale <= 1 && (Math.abs(r.left * 2 + r.width - innerWidth) > 0.1 ||
                        Math.abs(r.top * 2 + r.height - innerHeight) > 0.1)))
      throw Error('fit at ' + scale);
  };
  try {
    if (innerWidth !== 640 || innerHeight !== 360) throw Error('viewport');
    if (!(svg.viewBox.baseVal.width > 0 && svg.viewBox.baseVal.height > 0))
      throw Error('viewBox');
    check(1);
    dispatch('gesturestart', {});
    dispatch('gesturechange', {scale:2});
    dispatch('wheel', {ctrlKey:true, deltaY:50});
    check(2);
    dispatch('gesturechange', {scale:1});
    check(1);
    dispatch('gesturechange', {scale:0.5});
    dispatch('gestureend', {});
    check(0.5);
    dispatch('wheel', {ctrlKey:true, deltaY:500});
    check(0.25);
    dispatch('wheel', {ctrlKey:true, deltaY:-500});
    check(5);
    window.chroSvgZoom(0);
    check(1);
    window.chroSvgZoom(1.25);
    check(1.25);
    // Inspect the pinned rect from inside this test document only.
    const attach = Element.prototype.attachShadow;
    let overlay;
    Element.prototype.attachShadow = function(options) {
      overlay = attach.call(this, options);
      return overlay;
    };
    addEventListener('message', event => {
      if (event.data.type !== 'chro:annotate-sync') return;
      requestAnimationFrame(() => {
        const pin = overlay?.querySelector('.pin-box')?.style;
        const r = box.getBoundingClientRect();
        if (!pin || Math.abs(parseFloat(pin.left) - r.x) > 0.1 || Math.abs(parseFloat(pin.width) - r.width) > 0.1 ||
            Math.abs(parseFloat(pin.top) - r.y) > 0.1 || Math.abs(parseFloat(pin.height) - r.height) > 0.1)
          return fail('pin');
        click();
        if (!overlay.querySelector('textarea')) return fail('annotation');
        parent.postMessage('ok', '*');
      });
    });
    click();
  } catch (e) { fail(e); }
}));
]]></script></svg>"#;
    for (i, attrs) in [
        r#"width="1960" height="1910" viewBox="0 0 1960 1910""#,
        r#"viewBox="0 0 1600 800""#,
        r#"width="1200" height="800""#,
    ]
    .iter()
    .enumerate()
    {
        std::fs::write(
            browser.checkout.join(format!("fit{i}.svg")),
            svg.replace("ATTRS", attrs),
        )
        .unwrap();
    }
    let page = r#"<!doctype html><title>pending</title><body><script>
(async () => {
  const grant = await fetch('/rpc/preview', {
    method: 'POST', headers: {'content-type':'application/json'},
    body: JSON.stringify({asset_path: ASSET_PATH})
  });
  const {prefix} = await grant.json();
  for (let i = 0; i < 3; i++) {
    const frame = document.createElement('iframe');
    frame.sandbox = 'allow-scripts';
    frame.width = 640;
    frame.height = 360;
    await new Promise((resolve, reject) => {
      let links = 0;
      function receive(event) {
        if (event.source !== frame.contentWindow) return;
        if (event.data.type === 'chro:preview-link') {
          if (++links > 1 || event.data.href !== 'note.md') return reject(Error('link'));
          frame.contentWindow.postMessage({
            type:'chro:annotate-sync', active:true, pins:[{selector:'#box'}]
          }, '*');
        } else if (typeof event.data === 'string') {
          removeEventListener('message', receive);
          if (event.data === 'ok' && links === 1) resolve();
          else reject(Error(i + ' ' + event.data));
        }
      }
      addEventListener('message', receive);
      frame.src = prefix + 'fit' + i + '.svg?preview_bridge=1';
      document.body.append(frame);
    });
    frame.remove();
  }
  document.title = 'preview-ready';
})().catch(error => { document.title = 'failed ' + error; });
</script>"#;
    std::fs::write(
        browser._directory.path().join("web/index.html"),
        page.replace(
            "ASSET_PATH",
            &serde_json::json!(browser.project_assets()).to_string(),
        ),
    )
    .unwrap();
    assert_preview_ready(&browser).await;
}

async fn assert_preview_ready(browser: &Browser) {
    let handoff = format!(
        "{}/auth/handoff?token={}",
        browser.url,
        browser.mint().await
    );
    let profile = tempfile::tempdir().unwrap();
    let mut chrome = process::tokio_command(headless_chrome())
        .args([
            "--headless=new",
            "--disable-gpu",
            "--no-first-run",
            "--no-default-browser-check",
            "--use-mock-keychain",
            "--password-store=basic",
            "--remote-debugging-port=0",
        ])
        .arg(format!("--user-data-dir={}", profile.path().display()))
        .arg(&handoff)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let title = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        poll_title(profile.path(), "preview-ready"),
    )
    .await;
    let _ = chrome.kill().await;
    assert_eq!(
        title.unwrap_or_else(|_| "timed out".into()),
        "preview-ready",
        "the preview frame did not report inside the require-corp page"
    );
}

/// Read the page title over the DevTools protocol until it equals `want`,
/// returning the last title seen. The caller bounds the wait in real time;
/// a fixed virtual-time budget raced the out-of-process sandboxed frame
/// under load.
async fn poll_title(profile: &std::path::Path, want: &str) -> String {
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::Message;
    let port = loop {
        if let Ok(text) = std::fs::read_to_string(profile.join("DevToolsActivePort")) {
            if let Some(port) = text.lines().next().filter(|line| !line.is_empty()) {
                break port.to_owned();
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    let socket_url = loop {
        let targets: Option<Vec<serde_json::Value>> =
            match reqwest::get(format!("http://127.0.0.1:{port}/json/list")).await {
                Ok(response) => response.json().await.ok(),
                Err(_) => None,
            };
        if let Some(url) = targets.into_iter().flatten().find_map(|target| {
            (target["type"] == "page")
                .then(|| target["webSocketDebuggerUrl"].as_str().map(str::to_owned))
                .flatten()
        }) {
            break url;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    let (mut socket, _) = tokio_tungstenite::connect_async(socket_url).await.unwrap();
    let mut id = 0_u64;
    loop {
        id += 1;
        let request = serde_json::json!({
            "id": id,
            "method": "Runtime.evaluate",
            "params": { "expression": "document.title", "returnByValue": true },
        });
        socket
            .send(Message::Text(request.to_string()))
            .await
            .unwrap();
        let title = loop {
            let Some(Ok(Message::Text(text))) = socket.next().await else {
                panic!("DevTools connection closed");
            };
            let reply: serde_json::Value = serde_json::from_str(&text).unwrap();
            if reply["id"] == id {
                break reply["result"]["result"]["value"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
            }
        };
        if title == want || title.starts_with("failed") {
            return title;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// A strong validator: the quoted SHA-256 of the bytes sent.
fn strong_etag(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("\"{hex}\"")
}

impl Browser {
    async fn bundle_file(
        &self,
        cookie: &str,
        path: &str,
        accept_encoding: Option<&str>,
        if_none_match: Option<&str>,
    ) -> reqwest::Response {
        let mut request = self
            .client
            .get(format!("{}{path}", self.url))
            .header(header::COOKIE, cookie);
        if let Some(value) = accept_encoding {
            request = request.header(header::ACCEPT_ENCODING, value);
        }
        if let Some(value) = if_none_match {
            request = request.header(header::IF_NONE_MATCH, value);
        }
        request.send().await.unwrap()
    }
}

#[tokio::test]
async fn bundle_serves_precompressed_variants_the_client_accepts() {
    let browser = Browser::new().await;
    let cookie = browser.cookie().await;
    for (accept, encoding, bytes) in [
        (Some("gzip, deflate, br, zstd"), Some("br"), APP_JS_BR),
        (Some("gzip"), Some("gzip"), APP_JS_GZ),
        (Some("br;q=0, gzip;q=0.8"), Some("gzip"), APP_JS_GZ),
        (Some("*"), Some("br"), APP_JS_BR),
        (Some("*, br;q=0, gzip;q=0"), None, APP_JS),
        (Some("identity"), None, APP_JS),
        (None, None, APP_JS),
    ] {
        let response = browser.bundle_file(&cookie, "/app.js", accept, None).await;
        assert_eq!(response.status(), StatusCode::OK, "{accept:?}");
        let headers = response.headers().clone();
        assert_eq!(
            headers
                .get(header::CONTENT_ENCODING)
                .map(|value| value.to_str().unwrap()),
            encoding,
            "{accept:?}"
        );
        assert_eq!(headers[header::VARY], "Accept-Encoding", "{accept:?}");
        assert!(
            headers[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .contains("javascript"),
            "{accept:?}"
        );
        assert_eq!(headers[header::CACHE_CONTROL], "no-cache");
        assert_eq!(headers[header::ETAG], strong_etag(bytes).as_str());
        assert_eq!(
            headers[header::CONTENT_LENGTH],
            bytes.len().to_string().as_str()
        );
        assert_eq!(
            response.bytes().await.unwrap().as_ref(),
            bytes,
            "{accept:?}"
        );
    }
}

#[tokio::test]
async fn bundle_answers_a_matching_if_none_match_with_304() {
    let browser = Browser::new().await;
    let cookie = browser.cookie().await;

    let brotli = strong_etag(APP_JS_BR);
    let identity = strong_etag(APP_JS);
    let unchanged = browser
        .bundle_file(&cookie, "/app.js", Some("br"), Some(&brotli))
        .await;
    assert_eq!(unchanged.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(unchanged.headers()[header::ETAG], brotli.as_str());
    assert_eq!(unchanged.headers()[header::VARY], "Accept-Encoding");
    assert_eq!(unchanged.headers()[header::CACHE_CONTROL], "no-cache");
    assert!(unchanged.bytes().await.unwrap().is_empty());

    // A list, or the weak form of the same tag, still matches.
    let listed = format!("\"stale\", W/{brotli}");
    let weak = browser
        .bundle_file(&cookie, "/app.js", Some("br"), Some(&listed))
        .await;
    assert_eq!(weak.status(), StatusCode::NOT_MODIFIED);

    // The identity tag does not validate the brotli representation.
    let other = browser
        .bundle_file(&cookie, "/app.js", Some("br"), Some(&identity))
        .await;
    assert_eq!(other.status(), StatusCode::OK);
    assert_eq!(other.bytes().await.unwrap().as_ref(), APP_JS_BR);

    // Files without variants, the index included, revalidate the same way.
    for (path, bytes) in [
        ("/test.wasm", &b"\0asm\x01\0\0\0"[..]),
        ("/", &b"<!doctype html><title>Browser test</title>"[..]),
    ] {
        let first = browser.bundle_file(&cookie, path, Some("br"), None).await;
        assert_eq!(first.status(), StatusCode::OK, "{path}");
        assert!(first.headers().get(header::CONTENT_ENCODING).is_none());
        let tag = first.headers()[header::ETAG].to_str().unwrap().to_owned();
        assert_eq!(tag, strong_etag(bytes), "{path}");
        let again = browser
            .bundle_file(&cookie, path, Some("br"), Some(&tag))
            .await;
        assert_eq!(again.status(), StatusCode::NOT_MODIFIED, "{path}");
        assert_eq!(again.headers()[header::CACHE_CONTROL], "no-cache");
    }
}
