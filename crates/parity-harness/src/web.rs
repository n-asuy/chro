//! Capturing scenes from the web client in headless Chromium.
//!
//! The page is served by an isolated `chro-server` with the web bundle and
//! signed in through a one-time handoff. The client is opened at
//! `/?backend=<renderer>#<route>` (the renderer in the query, the shell
//! route in the fragment) with the viewport, scale, time zone and locale
//! emulated, and read through its parity probe,
//! `window.__chroParity.snapshot()`.

use std::path::Path;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::capture::{CaptureTarget, ClientParityConfig, SampleGate};
use crate::capture_spec::{Modifier, Renderer, SceneSpec};
use crate::server::ServerClient;
use crate::web_suite::{PollClock, ProbeSnapshot, SystemPollClock};

/// Software rendering for headless Chromium (plan E2).
pub const RENDERER_FLAGS: [&str; 2] = ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"];

/// The page address that opens `route` with `renderer`.
pub fn client_url(base: &str, renderer: &str, route: &str) -> String {
    format!("{}/?backend={renderer}#{route}", base.trim_end_matches('/'))
}

/// The script that sets the client config before any page script runs.
pub fn config_script(config: &ClientParityConfig) -> String {
    format!(
        "window.__chroParityConfig = {};",
        serde_json::to_string(config).expect("the config serializes")
    )
}

/// The CDP modifier bitfield (1 Alt, 2 Control, 4 Meta, 8 Shift) on Linux,
/// where the primary modifier is Control.
pub fn cdp_modifiers(modifiers: &[Modifier]) -> i64 {
    modifiers
        .iter()
        .map(|modifier| match modifier {
            Modifier::Alt => 1,
            Modifier::Primary => 2,
            Modifier::Shift => 8,
        })
        .fold(0, |bits, bit| bits | bit)
}

/// Standard base64 with padding, as CDP returns screenshots.
pub fn decode_base64(text: &str) -> Result<Vec<u8>> {
    fn value(byte: u8) -> Option<u32> {
        Some(match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    }
    let bytes = text.trim().as_bytes();
    if !bytes.len().is_multiple_of(4) {
        bail!("base64 text of length {} is not padded", bytes.len());
    }
    let mut output = Vec::with_capacity(bytes.len() / 4 * 3);
    for (index, quad) in bytes.chunks(4).enumerate() {
        let last = index == bytes.len() / 4 - 1;
        let padding = quad.iter().rev().take_while(|byte| **byte == b'=').count();
        if padding > 2 || (padding > 0 && !last) {
            bail!("base64 padding inside the text");
        }
        let mut group = 0_u32;
        for byte in &quad[..4 - padding] {
            group = group << 6
                | value(*byte).with_context(|| format!("byte {byte:#04x} is not base64"))?;
        }
        group <<= 6 * padding as u32;
        let decoded = [(group >> 16) as u8, (group >> 8) as u8, group as u8];
        output.extend_from_slice(&decoded[..3 - padding]);
    }
    Ok(output)
}

/// The web client in one headless Chromium with a fresh profile.
pub struct WebTarget {
    runtime: tokio::runtime::Runtime,
    browser: browser::Browser,
    server: ServerClient,
    timeout: Duration,
    /// The device scale the browser was started with.
    scale: f32,
    /// The renderer the browser was started for.
    renderer: Renderer,
    /// The page script that sets the current scene's config.
    config_script: Option<String>,
    clock: SystemPollClock,
    gate: SampleGate,
    _chrome_profile: tempfile::TempDir,
}

/// Chromium's flags for captures at `scale` with `renderer`: software
/// rendering, the device scale set as a real display has it
/// (`--force-device-scale-factor`) rather than emulated over CDP, and for
/// WebGPU `--enable-unsafe-webgpu`, without which headless Chromium offers
/// no adapter (with it, SwiftShader's). One browser serves one scale and
/// renderer.
pub fn chromium_args(scale: f32, renderer: Renderer) -> Vec<String> {
    let mut args: Vec<String> = RENDERER_FLAGS.iter().map(|flag| flag.to_string()).collect();
    args.push(format!("--force-device-scale-factor={scale}"));
    if renderer == Renderer::Webgpu {
        args.push("--enable-unsafe-webgpu".to_string());
    }
    args
}

impl WebTarget {
    /// Launch Chromium at device scale `scale` for the client `server` serves.
    pub fn launch(
        server: ServerClient,
        timeout: Duration,
        scale: f32,
        renderer: Renderer,
    ) -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .context("start the browser runtime")?;
        let chrome_profile = tempfile::tempdir().context("create the Chromium profile")?;
        let config = browser::LaunchConfig {
            user_data_dir: chrome_profile.path().to_path_buf(),
            headless: true,
            start_url: None,
            extra_args: chromium_args(scale, renderer),
        };
        let browser = runtime
            .block_on(browser::Browser::launch(config))
            .context("launch Chromium")?;
        let target = Self {
            runtime,
            browser,
            server,
            timeout,
            scale,
            renderer,
            config_script: None,
            clock: SystemPollClock::default(),
            gate: SampleGate::default(),
            _chrome_profile: chrome_profile,
        };
        target.page(
            "Emulation.setTimezoneOverride",
            json!({ "timezoneId": crate::capture::CAPTURE_TIMEZONE }),
        )?;
        Ok(target)
    }

    /// Serve the next scenes from `server` (a restarted isolated server).
    pub fn use_server(&mut self, server: ServerClient) {
        self.server = server;
    }

    /// The device scale and renderer the browser was started for.
    pub fn serves(&self, scene: &SceneSpec) -> bool {
        self.scale == scene.scale && self.renderer == scene.renderer
    }

    /// A command to the attached page.
    fn page(&self, method: &str, params: Value) -> Result<Value> {
        let session = self.browser.session_id();
        self.runtime
            .block_on(self.browser.cdp().send(method, params, Some(&session)))
            .with_context(|| format!("CDP {method}"))
    }

    /// Evaluate `expression` in the page and return its JSON value.
    fn evaluate(&self, expression: &str) -> Result<Value> {
        let answer = self.page(
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
        )?;
        if let Some(exception) = answer.get("exceptionDetails") {
            bail!("the page threw evaluating {expression}: {exception}");
        }
        Ok(answer["result"]["value"].clone())
    }

    /// Wait until `expression` evaluates to `true`.
    fn wait_for(&self, expression: &str, what: &str) -> Result<()> {
        let mut clock = SystemPollClock::default();
        let start = clock.now();
        loop {
            if self.evaluate(expression).ok() == Some(Value::Bool(true)) {
                return Ok(());
            }
            if clock.now().saturating_sub(start) > self.timeout {
                bail!("{what} within {} s", self.timeout.as_secs());
            }
            clock.sleep(Duration::from_millis(100));
        }
    }

    fn acted(&mut self) {
        self.gate.action();
    }

    fn navigate(&self, url: &str) -> Result<()> {
        self.runtime
            .block_on(self.browser.navigate(url))
            .with_context(|| format!("navigate to {url}"))
    }
}

impl CaptureTarget for WebTarget {
    fn open(&mut self, scene: &SceneSpec, config: &ClientParityConfig) -> Result<()> {
        if !self.serves(scene) {
            bail!(
                "this browser runs at scale {} for {:?}, the scene at {} with {:?}",
                self.scale,
                self.renderer,
                scene.scale,
                scene.renderer
            );
        }
        let (width, height) = scene.viewport;
        // The viewport only; a device scale factor of 0 keeps the browser's.
        self.page(
            "Emulation.setDeviceMetricsOverride",
            json!({ "width": width, "height": height,
                    "deviceScaleFactor": 0, "mobile": false }),
        )?;
        // A locale override can only replace no override.
        self.page("Emulation.setLocaleOverride", json!({}))?;
        self.page(
            "Emulation.setLocaleOverride",
            json!({ "locale": scene.locale.as_str() }),
        )?;
        if let Some(identifier) = self.config_script.take() {
            self.page(
                "Page.removeScriptToEvaluateOnNewDocument",
                json!({ "identifier": identifier }),
            )?;
        }
        let added = self.page(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": config_script(config) }),
        )?;
        self.config_script = Some(
            added["identifier"]
                .as_str()
                .context("the page script has no identifier")?
                .to_string(),
        );
        // Nothing a previous scene stored in the page's origin survives.
        self.page(
            "Storage.clearDataForOrigin",
            json!({ "origin": self.server.url(), "storageTypes": "all" }),
        )?;
        let token = self.server.mint_handoff()?;
        self.navigate(&format!("{}/auth/handoff?token={token}", self.server.url()))?;
        self.wait_for(
            "document.readyState === 'complete' && location.pathname !== '/auth/handoff'",
            "the handoff did not sign the page in",
        )?;
        self.navigate(&client_url(
            self.server.url(),
            scene.renderer.as_str(),
            &scene.route,
        ))?;
        self.wait_for(
            "typeof window.__chroParity?.snapshot === 'function'",
            "the client exposed no parity probe",
        )?;
        self.gate = SampleGate::default();
        Ok(())
    }

    fn route(&mut self, route: &str) -> Result<()> {
        self.evaluate(&format!("location.hash = {}; true", json!(route)))?;
        self.acted();
        Ok(())
    }

    /// The first probe sample that can speak for the page after the last
    /// action (see [`SampleGate`]); the page holds none (`null`) before its
    /// first sample.
    fn snapshot(&mut self) -> Result<ProbeSnapshot> {
        let start = self.clock.now();
        loop {
            let value = self.evaluate("window.__chroParity.snapshot()")?;
            if !value.is_null() {
                let snapshot: ProbeSnapshot =
                    serde_json::from_value(value).context("decode the probe snapshot")?;
                if self.gate.accept(snapshot.sample) {
                    return Ok(snapshot);
                }
            }
            if self.clock.now().saturating_sub(start) > self.timeout {
                bail!(
                    "the client took no probe sample within {} s",
                    self.timeout.as_secs()
                );
            }
            self.clock.sleep(Duration::from_millis(100));
        }
    }

    fn click(&mut self, x: f32, y: f32) -> Result<()> {
        self.runtime
            .block_on(
                self.browser
                    .click(f64::from(x), f64::from(y), browser::MouseButton::Left, 1),
            )
            .context("click")?;
        self.acted();
        Ok(())
    }

    fn key(&mut self, key: &str, modifiers: &[Modifier]) -> Result<()> {
        self.runtime
            .block_on(self.browser.press_key(key, cdp_modifiers(modifiers)))
            .context("press a key")?;
        self.acted();
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        self.runtime
            .block_on(self.browser.type_text(text))
            .context("type text")?;
        self.acted();
        Ok(())
    }

    fn ime_compose(&mut self, text: &str) -> Result<()> {
        let end = text.encode_utf16().count();
        self.page(
            "Input.imeSetComposition",
            json!({ "text": text, "selectionStart": end, "selectionEnd": end }),
        )?;
        self.acted();
        Ok(())
    }

    fn ime_commit(&mut self, text: &str) -> Result<()> {
        self.page("Input.insertText", json!({ "text": text }))?;
        self.acted();
        Ok(())
    }

    fn screenshot(&mut self) -> Result<Option<Vec<u8>>> {
        let encoded = self
            .runtime
            .block_on(self.browser.capture_screenshot())
            .context("capture a screenshot")?;
        decode_base64(&encoded).map(Some)
    }

    fn close(&mut self) -> Result<()> {
        self.navigate("about:blank")
    }
}

impl Drop for WebTarget {
    fn drop(&mut self) {
        self.browser.shutdown();
    }
}

/// The web client's files must include `index.html` and `build.json`.
pub fn check_bundle(bundle: &Path) -> Result<()> {
    for file in ["index.html", "build.json"] {
        if !bundle.join(file).is_file() {
            bail!(
                "{} has no {file}; build the web bundle first",
                bundle.display()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_renderer_is_a_query_and_the_route_a_fragment() {
        assert_eq!(
            client_url(
                "http://127.0.0.1:4310/",
                "webgl",
                "/session?project=p&task=t"
            ),
            "http://127.0.0.1:4310/?backend=webgl#/session?project=p&task=t"
        );
    }

    #[test]
    fn the_config_is_a_page_global_object() {
        let scene = crate::capture_spec::CaptureSpecFile {
            viewport: (8, 4),
            scale: 2.0,
            themes: vec![crate::capture_spec::Theme::Light],
            locales: vec![crate::capture_spec::Locale::Ja],
            pixel_tolerance: Default::default(),
            geometry_tolerance: Default::default(),
            scenes: vec![crate::capture_spec::tests::template("settings")],
        }
        .scenes()
        .remove(0);
        let config = crate::capture::client_parity_config(
            &scene,
            &crate::capture::SceneContext {
                fixture_revision: "rev".to_string(),
                fixture_clock: "2026-12-04T09:00:00Z".to_string(),
                projects: Vec::new(),
            },
        )
        .unwrap();
        let script = config_script(&config);
        let json = script
            .strip_prefix("window.__chroParityConfig = ")
            .and_then(|rest| rest.strip_suffix(";"))
            .unwrap();
        let parsed: crate::capture::ClientParityConfig = serde_json::from_str(json).unwrap();
        assert_eq!(parsed, config);
    }

    #[test]
    fn the_device_scale_is_a_browser_flag() {
        assert_eq!(
            chromium_args(2.0, Renderer::Webgl),
            vec![
                "--use-angle=swiftshader",
                "--enable-unsafe-swiftshader",
                "--force-device-scale-factor=2"
            ]
        );
        // Without the flag headless Chromium offers no WebGPU adapter; with it
        // SwiftShader's (checked in chro-web-parity:1, 2026-12-05).
        assert_eq!(
            chromium_args(2.0, Renderer::Webgpu)
                .last()
                .map(String::as_str),
            Some("--enable-unsafe-webgpu")
        );
    }

    #[test]
    fn modifiers_become_the_cdp_bitfield() {
        assert_eq!(cdp_modifiers(&[]), 0);
        assert_eq!(cdp_modifiers(&[Modifier::Primary]), 2);
        assert_eq!(
            cdp_modifiers(&[Modifier::Primary, Modifier::Shift, Modifier::Alt]),
            11
        );
    }

    #[test]
    fn base64_decodes_with_and_without_padding_bytes() {
        assert_eq!(decode_base64("").unwrap(), b"");
        assert_eq!(decode_base64("Zg==").unwrap(), b"f");
        assert_eq!(decode_base64("Zm8=").unwrap(), b"fo");
        assert_eq!(decode_base64("Zm9v").unwrap(), b"foo");
        assert_eq!(decode_base64("Zm9vYmFy\n").unwrap(), b"foobar");
        assert_eq!(decode_base64("+/8=").unwrap(), [0xfb, 0xff]);
        assert!(decode_base64("Zm9").is_err());
        assert!(decode_base64("Zg==Zm9v").is_err());
        assert!(decode_base64("Zm9*").is_err());
    }
}
