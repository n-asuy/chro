use super::{frames::Frames, navigation, proxy, Action, PreviewSessionState, Viewport, BAD};
use axum::{http::StatusCode, Json};
use browser::{Browser, MouseButton};
use reqwest::Url;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;
use tokio::{sync::broadcast, task::JoinSet};

const FAILED: StatusCode = StatusCode::BAD_GATEWAY;

fn failed(error: browser::BrowserError) -> StatusCode {
    tracing::debug!(%error, "preview browser command failed");
    FAILED
}

pub(super) struct Session {
    // Stop the pumps and reap the browser before removing the profile.
    tasks: JoinSet<()>,
    browser: Browser,
    pub(super) _profile: tempfile::TempDir,
    pub allowed: proxy::Allowed,
    pub frames: Arc<Frames>,
    pub used: Instant,
    viewport: Viewport,
    loading: Arc<AtomicBool>,
    error: Option<String>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.tasks.abort_all();
        self.browser.shutdown();
        self.frames.close();
    }
}

impl Session {
    pub async fn start(
        ports: Vec<u16>,
        viewport: Viewport,
        #[cfg(test)] mock: Option<browser::CdpClient>,
    ) -> Result<Self, StatusCode> {
        let profile = tempfile::Builder::new()
            .prefix("chro-preview-")
            .tempdir()
            .map_err(|_| FAILED)?;
        let allowed: proxy::Allowed = Arc::new(ports.into());
        let mut tasks = JoinSet::new();
        let proxy = proxy::start(allowed.clone(), &mut tasks)
            .await
            .map_err(|_| FAILED)?;
        let launch = Browser::launch_preview(profile.path().to_owned(), proxy);
        #[cfg(test)]
        let launch = async {
            match mock {
                Some(cdp) => Browser::attach(cdp).await,
                None => launch.await,
            }
        };
        let browser = tokio::time::timeout(Duration::from_secs(12), launch)
            .await
            .map_err(|_| FAILED)?
            .map_err(failed)?;
        let mut session = Self {
            tasks,
            browser,
            _profile: profile,
            allowed,
            frames: Arc::default(),
            used: Instant::now(),
            viewport,
            loading: Arc::default(),
            error: None,
        };
        session.events();
        session.command("Network.enable", json!({})).await?;
        session
            .command(
                "Network.setBlockedURLs",
                json!({"urls":["file:*","filesystem:*","ftp:*"]}),
            )
            .await?;
        session
            .command(
                "Page.setInterceptFileChooserDialog",
                json!({"enabled":true}),
            )
            .await?;
        session
            .browser
            .cdp()
            .send(
                "Browser.setDownloadBehavior",
                json!({"behavior":"deny"}),
                None,
            )
            .await
            .map_err(failed)?;
        session
            .command(
                "Fetch.enable",
                json!({"patterns":[{"urlPattern":"*","requestStage":"Request"}]}),
            )
            .await?;
        Ok(session)
    }

    pub fn reap_when_idle(&mut self, slot: &Arc<super::Slot>) {
        self.tasks
            .spawn(super::expire(Arc::downgrade(slot), super::IDLE));
    }

    fn events(&mut self) {
        let mut rx = self.browser.events();
        let id = self.browser.session_id();
        let cdp = self.browser.cdp();
        let frames = self.frames.clone();
        let allowed = self.allowed.clone();
        let loading = self.loading.clone();
        self.tasks.spawn(async move {
            loop {
                let event = match rx.recv().await {
                    Ok(event) if event.session_id.as_deref() == Some(&id) => event,
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                };
                let params = event.params;
                let request_id = &params["requestId"];
                let (method, args) = match event.method.as_str() {
                    "Fetch.requestPaused" => {
                        let url = params["request"]["url"].as_str().unwrap_or_default();
                        if url.starts_with("http://")
                            && navigation(0, url, &allowed.read().unwrap()).is_ok()
                        {
                            ("Fetch.continueRequest", json!({"requestId":request_id}))
                        } else {
                            let failure =
                                json!({"requestId":request_id,"errorReason":"BlockedByClient"});
                            ("Fetch.failRequest", failure)
                        }
                    }
                    "Page.screencastFrame" => {
                        if let Some(data) = params["data"].as_str() {
                            frames.publish(data);
                        }
                        (
                            "Page.screencastFrameAck",
                            json!({"sessionId":params["sessionId"]}),
                        )
                    }
                    "Page.frameStartedLoading" => {
                        loading.store(true, Ordering::Relaxed);
                        continue;
                    }
                    "Page.frameStoppedLoading" | "Page.loadEventFired" => {
                        loading.store(false, Ordering::Relaxed);
                        continue;
                    }
                    "Page.javascriptDialogOpening" => {
                        ("Page.handleJavaScriptDialog", json!({"accept":false}))
                    }
                    _ => continue,
                };
                let _ = cdp.send(method, args, Some(&id)).await;
            }
        });
    }

    async fn command(&self, method: &str, params: Value) -> Result<Value, StatusCode> {
        self.browser.send_page(method, params).await.map_err(failed)
    }

    async fn emulate(&mut self, viewport: Viewport) -> Result<(), StatusCode> {
        let (width, height, scale, mobile) = viewport.metrics();
        self.command(
            "Emulation.setDeviceMetricsOverride",
            json!({"width":width,"height":height,"deviceScaleFactor":scale,"mobile":mobile}),
        )
        .await?;
        self.command(
            "Emulation.setTouchEmulationEnabled",
            json!({"enabled":mobile}),
        )
        .await?;
        self.viewport = Viewport {
            viewport_width: width,
            viewport_height: height,
            ..viewport
        };
        Ok(())
    }

    pub async fn open(&mut self, url: Url, viewport: Viewport) -> Result<(), StatusCode> {
        self.emulate(viewport).await?;
        self.navigate("Page.navigate", json!({"url":url.as_str()}))
            .await?;
        if self.frames.seq() == 0 {
            self.command("Page.resetNavigationHistory", json!({}))
                .await?;
            self.command(
                "Page.startScreencast",
                json!({"format":"jpeg","quality":78,"maxWidth":1280,"maxHeight":1600}),
            )
            .await?;
        }
        Ok(())
    }

    async fn navigate(&mut self, method: &str, params: Value) -> Result<(), StatusCode> {
        let mut events = self.browser.events();
        let id = self.browser.session_id();
        let response = self.command(method, params).await?;
        self.error = response["errorText"].as_str().map(str::to_owned);
        // Page.navigate can resolve before the new history entry is committed.
        let _ = tokio::time::timeout(Duration::from_millis(800), async {
            while let Ok(event) = events.recv().await {
                if event.session_id.as_deref() == Some(&id)
                    && matches!(
                        event.method.as_str(),
                        "Page.loadEventFired" | "Page.navigatedWithinDocument"
                    )
                {
                    break;
                }
            }
        })
        .await;
        Ok(())
    }

    pub async fn apply(&mut self, action: Action) -> Result<(), StatusCode> {
        let (w, h, ..) = self.viewport.metrics();
        let point = |nx: f64, ny: f64| {
            if !(0.0..=1.0).contains(&nx) || !(0.0..=1.0).contains(&ny) {
                return Err(BAD);
            }
            Ok((nx * f64::from(w), ny * f64::from(h)))
        };
        match action {
            Action::Open {
                port,
                path,
                viewport,
            } => {
                let url = navigation(port, &path, &self.allowed.read().unwrap())?;
                self.open(url, viewport).await?;
            }
            Action::Navigate { input } => {
                // A path-only navigation must preserve the hostname for cookies.
                let url = if input.starts_with('/') {
                    let page = self.browser.page_state().await.map_err(failed)?;
                    let current = navigation(0, &page.url, &self.allowed.read().unwrap())?;
                    let path = format!("{}{input}", current.origin().ascii_serialization());
                    navigation(0, &path, &self.allowed.read().unwrap())?
                } else {
                    navigation(0, &input, &self.allowed.read().unwrap())?
                };
                self.navigate("Page.navigate", json!({"url":url.as_str()}))
                    .await?;
            }
            Action::Back | Action::Forward => {
                let history = self.command("Page.getNavigationHistory", json!({})).await?;
                let index = history["currentIndex"].as_i64().ok_or(FAILED)?
                    + if matches!(action, Action::Back) {
                        -1
                    } else {
                        1
                    };
                if let Some(entry) = history["entries"].get(index as usize) {
                    navigation(
                        0,
                        entry["url"].as_str().ok_or(BAD)?,
                        &self.allowed.read().unwrap(),
                    )?;
                    self.navigate(
                        "Page.navigateToHistoryEntry",
                        json!({"entryId":entry["id"]}),
                    )
                    .await?;
                }
            }
            Action::Reload => self.navigate("Page.reload", json!({})).await?,
            Action::ViewMode { viewport } => self.emulate(viewport).await?,
            Action::Tap { nx, ny } => {
                let (x, y) = point(nx, ny)?;
                self.browser
                    .click(x, y, MouseButton::Left, 1)
                    .await
                    .map_err(failed)?;
            }
            Action::Wheel { nx, ny, dx, dy } => {
                let (x, y) = point(nx, ny)?;
                self.command(
                    "Input.dispatchMouseEvent",
                    json!({"type":"mouseWheel","x":x,"y":y,"deltaX":dx,"deltaY":dy}),
                )
                .await?;
            }
            Action::Type { text, submit } => {
                self.browser.type_text(&text).await.map_err(failed)?;
                if submit {
                    self.browser.press_key("Enter", 0).await.map_err(failed)?;
                }
            }
            Action::Key { key } => {
                let key = if key == "Space" { " " } else { &key };
                self.browser.press_key(key, 0).await.map_err(failed)?;
            }
            Action::Close => return Err(BAD),
        }
        Ok(())
    }

    pub async fn state(&self) -> Result<PreviewSessionState, StatusCode> {
        let page = self.browser.page_state().await.map_err(failed)?;
        let url = navigation(0, &page.url, &self.allowed.read().unwrap())?;
        let history = self.command("Page.getNavigationHistory", json!({})).await?;
        let index = history["currentIndex"].as_u64().ok_or(FAILED)? as usize;
        let entries = history["entries"].as_array().ok_or(FAILED)?;
        Ok(PreviewSessionState {
            port: url.port().ok_or(BAD)?,
            url: page.url,
            title: page.title,
            viewport: self.viewport,
            can_go_back: index > 0,
            can_go_forward: index + 1 < entries.len(),
            loading: self.loading.load(Ordering::Relaxed),
            seq: self.frames.seq(),
            error: self.error.clone(),
        })
    }

    pub async fn refresh(&self) -> Result<Json<Value>, StatusCode> {
        let (w, h, dpr, ..) = self.viewport.metrics();
        let scale = (1600.0 / (dpr * f64::from(w.max(h)))).min(1.);
        let params = json!({
            "format":"jpeg",
            "quality":80,
            "captureBeyondViewport":false,
            "clip":{"x":0,"y":0,"width":w,"height":h,"scale":scale}
        });
        let result = self.command("Page.captureScreenshot", params).await?;
        if !self.frames.publish(result["data"].as_str().ok_or(FAILED)?) && self.frames.seq() == 0 {
            return Err(FAILED);
        }
        Ok(Json(json!(self.state().await?)))
    }
}
