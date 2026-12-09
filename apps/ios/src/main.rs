//! Chro for iPhone.
//!
//! On iOS the process belongs to GPUI: `Application::run` enters UIKit's main
//! loop and never returns. On macOS the same views open in a phone-sized
//! window, so the interface can be developed and tested without a simulator.

use gpui::{px, size, App, AppContext, Bounds, WindowBounds, WindowOptions};
use ios::app::AppRoot;
use ios::launch::LaunchOptions;
use ios::services::pairing::HostLinks;
use ios::store::{Defaults, HostStore, TokenStore};
use ios::theme::{Appearance, Theme};
use mobile_link::client::{LinkTiming, WebSocketConnector};
use std::sync::Arc;

/// The phone's `UserDefaults` and Keychain.
#[cfg(target_os = "ios")]
fn stores() -> (Arc<dyn Defaults>, Arc<dyn TokenStore>) {
    use ios::store::{KeychainTokenStore, UserDefaults};
    (
        Arc::new(UserDefaults),
        Arc::new(KeychainTokenStore::default()),
    )
}

/// The development window keeps its pairings in one private directory
/// (`CHRO_IOS_STORE`, default `~/Library/Application Support/chro-ios-dev`).
#[cfg(not(target_os = "ios"))]
fn stores() -> (Arc<dyn Defaults>, Arc<dyn TokenStore>) {
    use ios::store::DirectoryStore;
    let dir = std::env::var_os("CHRO_IOS_STORE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").expect("HOME is set");
            std::path::Path::new(&home).join("Library/Application Support/chro-ios-dev")
        });
    let store = Arc::new(DirectoryStore::open(dir).expect("the development store opens"));
    (store.clone(), store)
}

/// URLs the platform asks the app to open, handed to the root view.
type Urls = futures::channel::mpsc::UnboundedReceiver<Vec<String>>;

fn open_root(runtime: tokio::runtime::Handle, mut urls: Urls, cx: &mut App) {
    Theme::install(Appearance::Light, cx);
    fluid_ui::init(fluid_ui::Appearance::Light, false, cx);
    // Before the launch ends, so the tap that launched the app is not lost.
    ios::bridge::notifications::become_delegate(cx);
    let (defaults, tokens) = stores();
    let links = HostLinks::new(
        Arc::new(HostStore::new(defaults.clone())),
        tokens,
        defaults,
        Arc::new(WebSocketConnector),
        LinkTiming::default(),
        runtime,
    );
    let options = if cfg!(target_os = "ios") {
        WindowOptions::default()
    } else {
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(393.), px(852.)),
                cx,
            ))),
            ..WindowOptions::default()
        }
    };
    let window = cx
        .open_window(options, |window, cx| {
            cx.new(|cx| AppRoot::new(links, LaunchOptions::current(), window, cx))
        })
        .expect("the root window opens");
    cx.spawn(async move |cx| {
        use futures::StreamExt;
        while let Some(batch) = urls.next().await {
            for url in batch {
                let _ = window.update(cx, |root, _, cx| root.open_url(&url, false, cx));
            }
        }
    })
    .detach();
    cx.activate(true);
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    // The link's sockets and timers; GPUI owns the main thread.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("chro-link")
        .enable_all()
        .build()
        .expect("the link runtime starts");
    let handle = runtime.handle().clone();
    // UIKit's main loop never returns on iOS, so the runtime lives for the process.
    std::mem::forget(runtime);
    let (url_sender, urls) = futures::channel::mpsc::unbounded();
    let app = gpui_platform::application().with_assets(ios::ui::Assets);
    app.on_open_urls(move |batch| {
        let _ = url_sender.unbounded_send(batch);
    });
    app.run(move |cx| open_root(handle, urls, cx));
}
