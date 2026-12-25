//! The phone app's assets (lucide glyphs, session icons, agent marks) and
//! the shapes only Android draws.
use crate::m3::LOADING_SHAPE;
use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == LOADING_SHAPE {
            return Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/loading-shape.svg"
            ))));
        }
        ios::ui::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        ios::ui::Assets.list(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_its_own_shape_and_the_shared_glyphs() {
        let shape = Assets.load(LOADING_SHAPE).unwrap().unwrap();
        assert!(shape.starts_with(b"<svg"));
        assert!(Assets.load("lucide/send.svg").unwrap().is_some());
        assert!(Assets.load("brand/inbox-tray.svg").unwrap().is_some());
    }
}
