//! Opening external links from app and user content: the policy lives in
//! `ui_core::external_url`; the open itself stays on GPUI so it runs inside
//! the user's gesture.

use gpui::{App, ClickEvent};
use ui_core::external_url::ExternalUrl;

/// Where a clicked web link opens. A plain click keeps the page in one of
/// the app's own browser tabs; holding the platform's secondary modifier
/// (Command on macOS, Control elsewhere) hands it to the system browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkOpener {
    InApp,
    System,
}

impl LinkOpener {
    pub fn for_click(event: &ClickEvent, cx: &App) -> Self {
        if event.modifiers().secondary(cx) {
            Self::System
        } else {
            Self::InApp
        }
    }
}

pub fn open(cx: &mut App, raw: &str) -> Result<(), String> {
    let url = ExternalUrl::parse(raw)?;
    cx.open_url(url.as_str());
    Ok(())
}
