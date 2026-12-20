//! Full-screen review and markup. No files are created by the viewer.
use super::photos::PickedPhoto;
use gpui::{App, Task, Window};

#[cfg(target_os = "ios")]
mod uikit;

/// Show encoded image bytes. Pass true from a composer to offer Attach.
/// The outer None means presentation failed. Closing without attaching
/// resolves the task to None. Share / Save never attaches automatically.
pub fn present(
    bytes: &[u8],
    allow_attach: bool,
    window: &Window,
    cx: &mut App,
) -> Option<Task<Option<PickedPhoto>>> {
    #[cfg(target_os = "ios")]
    return uikit::present(bytes, allow_attach, window, cx);
    #[cfg(not(target_os = "ios"))]
    {
        let _ = (bytes, allow_attach, window, cx);
        None
    }
}

#[cfg(any(target_os = "ios", test))]
mod markup {
    use super::PickedPhoto;
    use crate::bridge::photos::ImageType;

    pub fn attachment(data: Vec<u8>) -> PickedPhoto {
        PickedPhoto {
            data,
            name: "feedback.png".into(),
            image_type: ImageType::Png,
            identifier: uuid::Uuid::new_v4().to_string(),
        }
    }

    pub fn fit((w, h): (f64, f64), (width, height): (f64, f64)) -> (f64, f64) {
        let scale = (width / w).min(height / h);
        (w * scale, h * scale)
    }

    // Points are fractions of the unzoomed image, independent of scroll
    // offset, screen scale and output resolution.
    pub type Point = (f64, f64);

    #[derive(Default)]
    pub struct Ink {
        pub strokes: Vec<Vec<Point>>,
        pub active: Vec<Point>,
    }

    impl Ink {
        pub fn push(&mut self, (x, y): Point, (w, h): Point) {
            self.active.push((x / w, y / h));
        }

        pub fn finish(&mut self) {
            if !self.active.is_empty() {
                self.strokes.push(std::mem::take(&mut self.active));
            }
        }

        pub fn undo(&mut self) {
            self.strokes.pop();
        }
    }

    #[test]
    fn portrait_and_landscape_fit_without_cropping() {
        assert_eq!(fit((800., 400.), (320., 640.)), (320., 160.));
        assert_eq!(fit((400., 1200.), (320., 600.)), (200., 600.));
    }

    #[test]
    fn undo_removes_one_complete_stroke_and_preserves_image_coordinates() {
        let mut ink = Ink::default();
        ink.undo();
        ink.push((40., 100.), (160., 200.));
        ink.push((120., 150.), (160., 200.));
        ink.finish();
        ink.push((20., 50.), (80., 100.));
        ink.finish();
        assert_eq!(ink.strokes[0][0], ink.strokes[1][0]);
        ink.undo();
        assert_eq!(ink.strokes, [vec![(0.25, 0.5), (0.75, 0.75)]]);
        ink.undo();
        ink.finish();
        assert!(ink.strokes.is_empty());
    }

    #[test]
    fn exports_are_distinct_composer_photos() {
        let data = b"\x89PNG".to_vec();
        let photo = attachment(data.clone());
        assert_eq!(photo.data, data);
        assert_eq!(photo.image_type.mime(), "image/png");
        assert!(photo.name.ends_with(".png"));
        assert_ne!(photo.identifier, attachment(data).identifier);
    }
}
