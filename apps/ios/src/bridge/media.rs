//! Media the platform draws and plays.
//!
//! # API
//!
//! - [`PdfPages::new`] shows a PDF's bytes with PDFKit: continuous pages
//!   inset on a ground colour, 100% fitting the page width less 44pt
//!   margins. [`PdfPages::page_count`], [`PdfPages::set_zoom`] and
//!   [`PdfPages::set_rotation`] back the media header; render
//!   [`PdfPages::element`] where the pages go.
//! - [`MediaPlayer::new`] plays a video or audio file's bytes with the
//!   system player (AVKit's controls); it pauses and forgets its copy of the
//!   bytes when dropped.
//! - [`video_poster`] reads a video's first frame as JPEG bytes, at most
//!   480pt on a side, and its length.
//! - [`play_full_screen`] presents the system player over the whole screen,
//!   playing a video's bytes at once.
//!
//! These are not web views: WebKit loads media from an app-answered scheme
//! with byte-range requests (the web bridge answers whole bodies), and its
//! PDF view has no zoom steps, rotation or page count to drive a header.
//!
//! Elsewhere than iOS the views are [`MediaError::Unavailable`] and
//! [`video_poster`] reads nothing.
use super::native::NativeSlot;
use gpui::{App, IntoElement, Rgba, Task, Window};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MediaError {
    #[error("media views are not available here")]
    Unavailable,
    /// The bytes are not media the platform reads.
    #[error("the file cannot be read")]
    Unreadable,
}

/// pdf-viewer.tsx's zoom steps: ±25% within 50%–300%.
pub const PDF_ZOOM_MIN: f64 = 0.5;
pub const PDF_ZOOM_MAX: f64 = 3.;

pub struct PdfPages {
    slot: NativeSlot,
    page_count: usize,
    #[cfg(target_os = "ios")]
    pages: uikit::Pages,
}

impl PdfPages {
    pub fn new(
        bytes: &[u8],
        ground: Rgba,
        window: &Window,
        cx: &mut App,
    ) -> Result<Self, MediaError> {
        #[cfg(target_os = "ios")]
        {
            let _ = cx;
            let (pages, slot, page_count) = uikit::Pages::open(bytes, ground, window)?;
            Ok(Self {
                slot,
                page_count,
                pages,
            })
        }
        #[cfg(not(target_os = "ios"))]
        {
            let _ = (bytes, ground, window, cx);
            Err(MediaError::Unavailable)
        }
    }

    pub fn page_count(&self) -> usize {
        self.page_count
    }

    /// The zoom over the width-fitted scale.
    pub fn set_zoom(&self, zoom: f64) {
        #[cfg(target_os = "ios")]
        self.pages.set_zoom(zoom);
        #[cfg(not(target_os = "ios"))]
        let _ = zoom;
    }

    /// Turns every page to `degrees` (a multiple of 90).
    pub fn set_rotation(&self, degrees: i64) {
        #[cfg(target_os = "ios")]
        self.pages.set_rotation(degrees);
        #[cfg(not(target_os = "ios"))]
        let _ = degrees;
    }

    pub fn element(&self) -> impl IntoElement {
        self.slot.element()
    }
}

pub struct MediaPlayer {
    slot: NativeSlot,
    #[cfg(target_os = "ios")]
    _player: uikit::Player,
}

impl MediaPlayer {
    /// The system player over a copy of `bytes` named `name` (the extension
    /// tells AVFoundation the format).
    pub fn new(
        bytes: &[u8],
        name: &str,
        ground: Rgba,
        window: &Window,
        cx: &mut App,
    ) -> Result<Self, MediaError> {
        #[cfg(target_os = "ios")]
        {
            let _ = cx;
            let (player, slot) = uikit::Player::open(bytes, name, ground, window)?;
            Ok(Self {
                slot,
                _player: player,
            })
        }
        #[cfg(not(target_os = "ios"))]
        {
            let _ = (bytes, name, ground, window, cx);
            Err(MediaError::Unavailable)
        }
    }

    pub fn element(&self) -> impl IntoElement {
        self.slot.element()
    }
}

/// What stands for a video before it plays.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoPoster {
    /// The first frame as JPEG bytes.
    pub jpeg: Vec<u8>,
    /// The length, when the file states one.
    pub seconds: Option<f64>,
}

/// `m:ss` (or `h:mm:ss`) of a length, rounded down to the second.
pub fn duration_label(seconds: f64) -> String {
    let total = seconds.max(0.).floor() as u64;
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// A video's first frame and length; `None` when it cannot be read.
pub fn video_poster(bytes: Vec<u8>, name: &str, cx: &App) -> Task<Option<VideoPoster>> {
    #[cfg(target_os = "ios")]
    {
        let poster = uikit::video_poster(bytes, name);
        cx.background_executor()
            .spawn(async move { poster.await.ok().flatten() })
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = (bytes, name, cx);
        Task::ready(None)
    }
}

/// Plays a video's bytes in the system player over the whole screen. The
/// copy it plays from stays until the next video is played this way.
pub fn play_full_screen(bytes: &[u8], name: &str, window: &Window) -> Result<(), MediaError> {
    #[cfg(target_os = "ios")]
    return uikit::play_full_screen(bytes, name, window);
    #[cfg(not(target_os = "ios"))]
    {
        let _ = (bytes, name, window);
        Err(MediaError::Unavailable)
    }
}

/// A private directory holding a copy of media bytes under their file name,
/// removed when dropped.
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
struct TemporaryCopy {
    directory: std::path::PathBuf,
    file: std::path::PathBuf,
}

#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
impl TemporaryCopy {
    fn write(bytes: &[u8], name: &str) -> std::io::Result<Self> {
        let directory = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&directory)?;
        // Only the last component names the copy: a path never leaves the directory.
        let name = name
            .rsplit('/')
            .next()
            .filter(|n| !n.is_empty() && *n != "..")
            .unwrap_or("media");
        let file = directory.join(name);
        let copy = Self { directory, file };
        std::fs::write(&copy.file, bytes)?;
        Ok(copy)
    }
}

impl Drop for TemporaryCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

#[cfg(target_os = "ios")]
mod uikit {
    use super::{MediaError, TemporaryCopy, PDF_ZOOM_MAX, PDF_ZOOM_MIN};
    use crate::bridge::native::{
        host_view, main_thread, presenting_controller, ClippedView, NativeSlot,
    };
    use block2::RcBlock;
    use futures::channel::oneshot;
    use gpui::{Rgba, Window};
    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{msg_send, ClassType};
    use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::CGImage;
    use objc2_core_media::{CMTime, CMTimeFlags};
    use objc2_foundation::{NSData, NSError, NSObjectProtocol, NSString, NSURL};
    use objc2_ui_kit::{UIColor, UIEdgeInsets, UIScrollView, UIView, UIViewController};
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::Mutex;

    #[link(name = "PDFKit", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "AVKit", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "UIKit", kind = "framework")]
    unsafe extern "C" {
        fn UIImageJPEGRepresentation(image: &AnyObject, quality: CGFloat) -> *mut NSData;
    }

    /// The side margins of the pages (pdf-viewer.tsx `p-8` scaled to the phone).
    const SIDE_MARGIN: f64 = 44.;
    /// `kPDFDisplaySinglePageContinuous`, `kPDFDisplayDirectionVertical`, `kPDFDisplayBoxMediaBox`.
    const SINGLE_PAGE_CONTINUOUS: isize = 1;
    const VERTICAL: isize = 0;
    const MEDIA_BOX: isize = 0;

    fn class(name: &std::ffi::CStr) -> Result<&'static AnyClass, MediaError> {
        AnyClass::get(name).ok_or(MediaError::Unavailable)
    }

    fn color(rgba: Rgba) -> Retained<UIColor> {
        UIColor::colorWithRed_green_blue_alpha(
            rgba.r as f64,
            rgba.g as f64,
            rgba.b as f64,
            rgba.a as f64,
        )
    }

    /// The PDF view and what its fit is computed from.
    struct Fit {
        view: Retained<AnyObject>,
        zoom: Cell<f64>,
        width: Cell<f64>,
        opened_at_top: Cell<bool>,
    }

    impl Fit {
        /// Applies the zoom against the width-fitted scale of the (rotated)
        /// first page.
        fn refit(&self) {
            let width = self.width.get();
            if width <= 0. {
                return;
            }
            unsafe {
                let document: Option<Retained<AnyObject>> = msg_send![&self.view, document];
                let Some(document) = document else { return };
                let page: Option<Retained<AnyObject>> = msg_send![&document, pageAtIndex: 0usize];
                let Some(page) = page else { return };
                let bounds: CGRect = msg_send![&page, boundsForBox: MEDIA_BOX];
                let rotation: isize = msg_send![&page, rotation];
                let page_width = if rotation % 180 == 0 {
                    bounds.size.width
                } else {
                    bounds.size.height
                };
                if page_width.abs() <= 0. {
                    return;
                }
                let fit = (width - 2. * SIDE_MARGIN) / page_width.abs();
                let _: () = msg_send![&self.view, setAutoScales: false];
                let _: () = msg_send![&self.view, setMinScaleFactor: fit * PDF_ZOOM_MIN];
                let _: () = msg_send![&self.view, setMaxScaleFactor: fit * PDF_ZOOM_MAX];
                let _: () = msg_send![&self.view, setScaleFactor: fit * self.zoom.get()];
                // The first fit opens at the very top, the first page's top margin
                // showing like its sides: PDFKit keeps the offset it had at the old scale.
                if !self.opened_at_top.get() {
                    let view: &UIView = &*(Retained::as_ptr(&self.view) as *const UIView);
                    if let Some(scroll) = scroll_view(view) {
                        self.opened_at_top.set(true);
                        scroll.layoutIfNeeded();
                        let inset = scroll.adjustedContentInset();
                        let x = scroll.contentOffset().x;
                        scroll.setContentOffset_animated(CGPoint::new(x, -inset.top), false);
                    }
                }
            }
        }
    }

    fn scroll_view(view: &UIView) -> Option<Retained<UIScrollView>> {
        let scroll_class = UIScrollView::class();
        for subview in view.subviews().iter() {
            if subview.isKindOfClass(scroll_class) {
                // SAFETY: checked to be a UIScrollView.
                return Some(unsafe { Retained::cast_unchecked(subview) });
            }
            if let Some(nested) = scroll_view(&subview) {
                return Some(nested);
            }
        }
        None
    }

    pub(super) struct Pages {
        fit: Rc<Fit>,
    }

    impl Pages {
        pub(super) fn open(
            bytes: &[u8],
            ground: Rgba,
            window: &Window,
        ) -> Result<(Self, NativeSlot, usize), MediaError> {
            let host = host_view(window).ok_or(MediaError::Unavailable)?;
            let _ = main_thread();
            let data = NSData::with_bytes(bytes);
            unsafe {
                let allocated: Allocated<AnyObject> = msg_send![class(c"PDFDocument")?, alloc];
                let document: Option<Retained<AnyObject>> =
                    msg_send![allocated, initWithData: &*data];
                let document = document.ok_or(MediaError::Unreadable)?;
                let page_count: usize = msg_send![&document, pageCount];
                let view: Retained<AnyObject> = msg_send![class(c"PDFView")?, new];
                let _: () = msg_send![&view, setDisplayMode: SINGLE_PAGE_CONTINUOUS];
                let _: () = msg_send![&view, setDisplayDirection: VERTICAL];
                let _: () = msg_send![&view, setBackgroundColor: &*color(ground)];
                // The `pageShadowsEnabled` property's setter.
                let _: () = msg_send![&view, enablePageShadows: false];
                // `.pdf-page`: white pages inset on the grey ground.
                let _: () = msg_send![&view, setDisplaysPageBreaks: true];
                let margins = UIEdgeInsets {
                    top: 20.,
                    left: SIDE_MARGIN,
                    bottom: 24.,
                    right: SIDE_MARGIN,
                };
                let _: () = msg_send![&view, setPageBreakMargins: margins];
                let _: () = msg_send![&view, setDocument: &*document];
                let fit = Rc::new(Fit {
                    view: view.clone(),
                    zoom: Cell::new(1.),
                    width: Cell::new(0.),
                    opened_at_top: Cell::new(false),
                });
                let refit = Rc::downgrade(&fit);
                let shown: Retained<UIView> = Retained::cast_unchecked(view);
                let layout = Box::new(move |_: &UIView, size: CGSize| {
                    if let Some(fit) = refit.upgrade() {
                        if fit.width.get() != size.width {
                            fit.width.set(size.width);
                            fit.refit();
                        }
                    }
                });
                let slot = NativeSlot::new(Box::new(ClippedView::new(host, shown, Some(layout))));
                Ok((Self { fit }, slot, page_count))
            }
        }

        pub(super) fn set_zoom(&self, zoom: f64) {
            if self.fit.zoom.get() != zoom {
                self.fit.zoom.set(zoom);
                self.fit.refit();
            }
        }

        pub(super) fn set_rotation(&self, degrees: i64) {
            unsafe {
                let document: Option<Retained<AnyObject>> = msg_send![&self.fit.view, document];
                let Some(document) = document else { return };
                let count: usize = msg_send![&document, pageCount];
                let mut changed = false;
                for index in 0..count {
                    let page: Option<Retained<AnyObject>> =
                        msg_send![&document, pageAtIndex: index];
                    if let Some(page) = page {
                        let current: isize = msg_send![&page, rotation];
                        if current != degrees as isize {
                            let _: () = msg_send![&page, setRotation: degrees as isize];
                            changed = true;
                        }
                    }
                }
                if changed {
                    let _: () = msg_send![&self.fit.view, layoutDocumentView];
                    self.fit.refit();
                }
            }
        }
    }

    pub(super) struct Player {
        controller: Retained<UIViewController>,
        player: Retained<AnyObject>,
        _copy: TemporaryCopy,
    }

    impl Player {
        pub(super) fn open(
            bytes: &[u8],
            name: &str,
            ground: Rgba,
            window: &Window,
        ) -> Result<(Self, NativeSlot), MediaError> {
            let host = host_view(window).ok_or(MediaError::Unavailable)?;
            let copy = TemporaryCopy::write(bytes, name).map_err(|_| MediaError::Unreadable)?;
            let url = NSURL::fileURLWithPath(&NSString::from_str(&copy.file.to_string_lossy()));
            unsafe {
                let player: Retained<AnyObject> =
                    msg_send![class(c"AVPlayer")?, playerWithURL: &*url];
                let controller: Retained<AnyObject> =
                    msg_send![class(c"AVPlayerViewController")?, new];
                let controller: Retained<UIViewController> = Retained::cast_unchecked(controller);
                let _: () = msg_send![&controller, setPlayer: &*player];
                // Without a parent the player's controls do not respond.
                if let Some(parent) = presenting_controller(window) {
                    parent.addChildViewController(&controller);
                    controller.didMoveToParentViewController(Some(&parent));
                }
                let view = controller.view().ok_or(MediaError::Unavailable)?;
                view.setBackgroundColor(Some(&color(ground)));
                let slot = NativeSlot::new(Box::new(ClippedView::new(host, view, None)));
                Ok((
                    Self {
                        controller,
                        player,
                        _copy: copy,
                    },
                    slot,
                ))
            }
        }
    }

    impl Drop for Player {
        fn drop(&mut self) {
            unsafe {
                let _: () = msg_send![&self.player, pause];
                let _: () = msg_send![&self.controller, setPlayer: None::<&AnyObject>];
            }
            self.controller.willMoveToParentViewController(None);
            self.controller.removeFromParentViewController();
        }
    }

    thread_local! {
        /// The copy the full-screen player plays from.
        static PLAYING: std::cell::RefCell<Option<TemporaryCopy>> = const { std::cell::RefCell::new(None) };
    }

    pub(super) fn play_full_screen(
        bytes: &[u8],
        name: &str,
        window: &Window,
    ) -> Result<(), MediaError> {
        let presenter = presenting_controller(window).ok_or(MediaError::Unavailable)?;
        let copy = TemporaryCopy::write(bytes, name).map_err(|_| MediaError::Unreadable)?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(&copy.file.to_string_lossy()));
        unsafe {
            let player: Retained<AnyObject> = msg_send![class(c"AVPlayer")?, playerWithURL: &*url];
            let controller: Retained<AnyObject> = msg_send![class(c"AVPlayerViewController")?, new];
            let _: () = msg_send![&controller, setPlayer: &*player];
            let controller: Retained<UIViewController> = Retained::cast_unchecked(controller);
            presenter.presentViewController_animated_completion(&controller, true, None);
            let _: () = msg_send![&player, play];
        }
        PLAYING.with(|playing| *playing.borrow_mut() = Some(copy));
        Ok(())
    }

    /// Reads the first frame on AVFoundation's queue; the copy of the bytes
    /// lives until the frame is read.
    pub(super) fn video_poster(
        bytes: Vec<u8>,
        name: &str,
    ) -> oneshot::Receiver<Option<super::VideoPoster>> {
        let (sender, receiver) = oneshot::channel();
        let Ok(copy) = TemporaryCopy::write(&bytes, name) else {
            let _ = sender.send(None);
            return receiver;
        };
        let url = NSURL::fileURLWithPath(&NSString::from_str(&copy.file.to_string_lossy()));
        let started = (|| unsafe {
            let asset: Retained<AnyObject> = msg_send![
                AnyClass::get(c"AVURLAsset")?,
                URLAssetWithURL: &*url,
                options: None::<&AnyObject>
            ];
            let generator: Retained<AnyObject> = msg_send![
                AnyClass::get(c"AVAssetImageGenerator")?,
                assetImageGeneratorWithAsset: &*asset
            ];
            let _: () = msg_send![&generator, setAppliesPreferredTrackTransform: true];
            let _: () = msg_send![&generator, setMaximumSize: CGSize::new(480., 480.)];
            let length: CMTime = msg_send![&asset, duration];
            let seconds = (length.flags.0 & CMTimeFlags::Valid.0 != 0 && length.timescale > 0)
                .then(|| length.value as f64 / f64::from(length.timescale));
            Some((generator, seconds))
        })();
        let Some((generator, seconds)) = started else {
            let _ = sender.send(None);
            return receiver;
        };
        let answer = Mutex::new(Some((sender, copy)));
        let handler = RcBlock::new(move |image: *const CGImage, _: CMTime, _: *mut NSError| {
            let Some((sender, copy)) = answer.lock().ok().and_then(|mut a| a.take()) else {
                return;
            };
            let jpeg = unsafe { image.as_ref() }.and_then(|image| unsafe {
                let ui_image: Option<Retained<AnyObject>> =
                    msg_send![AnyClass::get(c"UIImage")?, imageWithCGImage: image];
                let ui_image = ui_image?;
                let data = UIImageJPEGRepresentation(&ui_image, 0.9);
                Retained::retain_autoreleased(data).map(|data| data.to_vec())
            });
            drop(copy);
            let _ = sender.send(jpeg.map(|jpeg| super::VideoPoster { jpeg, seconds }));
        });
        let zero = CMTime {
            value: 0,
            timescale: 1,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        };
        unsafe {
            let _: () = msg_send![
                &generator,
                generateCGImageAsynchronouslyForTime: zero,
                completionHandler: &*handler
            ];
        }
        receiver
    }
}

#[cfg(test)]
mod tests {
    use super::{duration_label, TemporaryCopy};

    #[test]
    fn lengths_read_as_minutes_and_seconds() {
        assert_eq!(duration_label(5.4), "0:05");
        assert_eq!(duration_label(65.), "1:05");
        assert_eq!(duration_label(3725.9), "1:02:05");
        assert_eq!(duration_label(-1.), "0:00");
    }

    #[test]
    fn copies_keep_the_file_name_and_vanish_when_dropped() {
        let copy = TemporaryCopy::write(b"bytes", "clips/../../intro.mp4").unwrap();
        assert_eq!(copy.file.file_name().unwrap(), "intro.mp4");
        assert!(copy.file.starts_with(&copy.directory));
        assert_eq!(std::fs::read(&copy.file).unwrap(), b"bytes");
        let directory = copy.directory.clone();
        drop(copy);
        assert!(!directory.exists());
        let odd = TemporaryCopy::write(b"", "..").unwrap();
        assert_eq!(odd.file.file_name().unwrap(), "media");
    }
}
