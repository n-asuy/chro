//! Opening external links from app and user content: the policy lives in
//! `ui_core::external_url`; the open itself stays on GPUI so it runs inside
//! the user's gesture.

use gpui::App;
use ui_core::external_url::ExternalUrl;

pub fn open(cx: &mut App, raw: &str) -> Result<(), String> {
    let url = ExternalUrl::parse(raw)?;
    cx.open_url(url.as_str());
    Ok(())
}
