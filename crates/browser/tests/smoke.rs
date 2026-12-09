//! Real Chrome smoke tests; ignored by default because they launch a browser.
//! Run explicitly with `cargo test -p browser --test smoke -- --ignored`.

use std::{path::PathBuf, time::Duration};

use browser::{Browser, CdpEvent, LaunchConfig};
use tokio::sync::broadcast;

struct Fixture {
    browser: Browser,
    profile: PathBuf,
}

impl Fixture {
    async fn launch() -> Self {
        let profile =
            std::env::temp_dir().join(format!("chro-browser-smoke-{}", uuid::Uuid::new_v4()));
        let browser = Browser::launch(LaunchConfig {
            user_data_dir: profile.clone(),
            headless: true,
            start_url: None,
            extra_args: Vec::new(),
        })
        .await
        .expect("launch Chrome");
        Self { browser, profile }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.browser.shutdown();
        let _ = std::fs::remove_dir_all(&self.profile);
    }
}

async fn next_event(
    browser: &Browser,
    events: &mut broadcast::Receiver<CdpEvent>,
    method: &str,
) -> CdpEvent {
    let session = browser.session_id();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let event = events.recv().await.expect("Chrome event stream");
            if event.method == method && event.session_id.as_deref() == Some(session.as_str()) {
                return event;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {method} event within 3s"))
}

async fn navigate(browser: &Browser, url: &str) {
    let mut events = browser.events();
    browser.navigate(url).await.expect("navigate");
    next_event(browser, &mut events, "Page.loadEventFired").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a local Chrome install and launches a browser process"]
async fn launches_navigates_and_streams() {
    let fixture = Fixture::launch().await;
    let browser = &fixture.browser;
    navigate(
        browser,
        "data:text/html,<title>Smoke</title><h1>hello chro</h1>",
    )
    .await;
    let state = browser.page_state().await.expect("page state");
    assert!(
        state.url.starts_with("data:text/html"),
        "unexpected url: {}",
        state.url
    );
    let shot = browser.capture_screenshot().await.expect("screenshot");
    assert!(!shot.is_empty(), "screenshot was empty");

    let mut events = browser.events();
    browser
        .start_screencast(800, 600, 60)
        .await
        .expect("start screencast");
    let frame = next_event(browser, &mut events, "Page.screencastFrame").await;
    let data = frame
        .params
        .get("data")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert!(!data.is_empty(), "screencast frame had no data");
    if let Some(session_id) = frame.params.get("sessionId").and_then(|v| v.as_i64()) {
        browser.ack_screencast(session_id).await.expect("ack");
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a local Chrome install and launches a browser process"]
async fn click_reaches_the_live_page() {
    let fixture = Fixture::launch().await;
    let browser = &fixture.browser;
    navigate(
        browser,
        "data:text/html,<title>before</title>\
        <button style='position:fixed;inset:0;width:100%;height:100%' \
        onclick=\"document.title='after-click';console.log('click-complete')\">hit me</button>",
    )
    .await;
    assert_eq!(
        browser.page_state().await.expect("state").title,
        "before",
        "title should start unchanged"
    );
    let mut events = browser.events();
    browser
        .click(60.0, 60.0, browser::MouseButton::Left, 1)
        .await
        .expect("click");
    next_event(browser, &mut events, "Runtime.consoleAPICalled").await;
    assert_eq!(
        browser.page_state().await.expect("state").title,
        "after-click",
        "click never reached the page"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a local Chrome install and launches a browser process"]
async fn typing_is_not_doubled() {
    let fixture = Fixture::launch().await;
    let browser = &fixture.browser;
    navigate(browser, "data:text/html,<title>empty</title>\
        <input autofocus oninput=\"document.title=this.value||'empty';console.log('input-complete')\">").await;
    let mut events = browser.events();
    for ch in ["h", "e", "l", "l", "o"] {
        browser.press_key(ch, 0).await.expect("press");
        next_event(browser, &mut events, "Runtime.consoleAPICalled").await;
    }
    assert_eq!(
        browser.page_state().await.expect("state").title,
        "hello",
        "typing was doubled or lost"
    );
}
