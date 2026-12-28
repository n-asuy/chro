//! Screen capture for `Media::screens` and `Media::capture_screen`:
//! ScreenCaptureKit on macOS 14 and later. Captures leave out the app's
//! overlay windows (the edge and the region picker), which register here when
//! the edge platform configures them.

#[cfg(target_os = "macos")]
use std::cell::RefCell;

use ui_core::host::{Blob, HostError, HostFuture, Screen, ScreenRegion};

/// The overlays every capture leaves out, by window number. Only macOS has
/// overlays to leave out; elsewhere captures are unsupported.
#[derive(Default)]
pub(crate) struct ScreenCapture {
    #[cfg(target_os = "macos")]
    excluded: RefCell<Vec<u32>>,
}

impl ScreenCapture {
    /// Leave window `number` out of captures while it exists.
    #[cfg(target_os = "macos")]
    pub(crate) fn exclude_window(&self, number: u32) {
        let mut excluded = self.excluded.borrow_mut();
        if !excluded.contains(&number) {
            excluded.push(number);
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn release_window(&self, number: u32) {
        self.excluded
            .borrow_mut()
            .retain(|excluded| *excluded != number);
    }

    pub(crate) fn supported() -> bool {
        #[cfg(target_os = "macos")]
        {
            platform::supported()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    pub(crate) fn screens(&self) -> Result<Vec<Screen>, HostError> {
        #[cfg(target_os = "macos")]
        {
            if !Self::supported() {
                return Err(HostError::Unsupported);
            }
            platform::screens().map_err(|error| HostError::Io(format!("{error:#}")))
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(HostError::Unsupported)
        }
    }

    /// Ask the same API that will supply the capture filter. Never gate
    /// capture on CoreGraphics' cached preflight result.
    #[cfg(target_os = "macos")]
    pub(crate) async fn probe() -> Result<(), HostError> {
        if !Self::supported() {
            return Err(HostError::Unsupported);
        }
        platform::probe()
            .await
            .map_err(|_| HostError::Disconnected)?
    }

    pub(crate) fn capture(&self, region: Option<ScreenRegion>) -> HostFuture<Blob> {
        #[cfg(target_os = "macos")]
        {
            if !Self::supported() {
                return Box::pin(futures::future::ready(Err(HostError::Unsupported)));
            }
            let target = match platform::capture_target(region) {
                Ok(target) => target,
                Err(error) => {
                    return Box::pin(futures::future::ready(Err(HostError::InvalidInput(
                        format!("{error:#}"),
                    ))))
                }
            };
            let (display_id, scale, rect) = target;
            let screen = ScreenInfo {
                display_id,
                preview: false,
                scale,
                excluded: self.excluded.borrow().clone(),
            };
            Box::pin(async move {
                platform::screenshot(screen, rect).await.map(|bytes| Blob {
                    name: "Screen capture.png".into(),
                    mime: "image/png".into(),
                    bytes,
                })
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = region;
            Box::pin(futures::future::ready(Err(HostError::Unsupported)))
        }
    }

    /// The first screen is the menu-bar display. Pin it for this consent
    /// period so moving the key window never shares another display.
    #[cfg(target_os = "macos")]
    pub(crate) fn preview(&self) -> Result<ui_core::host::ScreenPreview, HostError> {
        if !Self::supported() {
            return Err(HostError::Unsupported);
        }
        let main = platform::screens()
            .map_err(|e| HostError::Io(e.to_string()))?
            .into_iter()
            .next()
            .ok_or_else(|| HostError::Io("no display".into()))?;
        let rect = PickedRect {
            x: 0.,
            y: 0.,
            width: main.bounds.width.into(),
            height: main.bounds.height.into(),
        };
        let screen = ScreenInfo {
            display_id: main.id.0 as u32,
            scale: f64::from(main.scale).min(1600. / rect.width.max(rect.height)),
            excluded: self.excluded.borrow().clone(),
            preview: true,
        };
        Ok(Box::new(move || {
            let screen = screen.clone();
            Box::pin(platform::screenshot(screen, rect))
        }))
    }

    /// Cover the screen under the pointer with `ns_window`, above the menu
    /// bar; that screen's id and scale and the window's number. Main thread.
    #[cfg(target_os = "macos")]
    pub(crate) fn cover_pointer_screen(
        ns_window: *mut std::ffi::c_void,
    ) -> anyhow::Result<(u32, f64, u32)> {
        platform::cover_pointer_screen(ns_window)
    }
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug)]
struct PickedRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[cfg(target_os = "macos")]
#[derive(Clone, Debug)]
struct ScreenInfo {
    display_id: u32,
    preview: bool,
    scale: f64,
    excluded: Vec<u32>,
}

#[cfg(target_os = "macos")]
fn pixel_size(rect: PickedRect, scale: f64) -> (usize, usize) {
    (
        ((rect.width * scale).round().max(1.0)) as usize,
        ((rect.height * scale).round().max(1.0)) as usize,
    )
}

#[cfg(target_os = "macos")]
fn load_capture_framework() -> bool {
    !unsafe {
        libc::dlopen(
            c"/System/Library/Frameworks/ScreenCaptureKit.framework/ScreenCaptureKit".as_ptr(),
            libc::RTLD_LAZY,
        )
    }
    .is_null()
}

#[cfg(target_os = "macos")]
mod platform {
    use std::sync::{Arc, Mutex};

    use anyhow::{anyhow, Result};
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::{AllocAnyThread, MainThreadMarker};
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSEvent, NSScreen, NSWindow};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_core_graphics::CGImage;
    use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSString};
    use objc2_screen_capture_kit::{
        SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration, SCWindow,
    };

    use ui_core::host::HostError;

    use super::{load_capture_framework, pixel_size, PickedRect, ScreenInfo};

    use crate::host::edge::native::CAPTURE_LEVEL;

    pub fn supported() -> bool {
        load_capture_framework() && objc2::runtime::AnyClass::get(c"SCScreenshotManager").is_some()
    }

    /// The window under `ns_window`, as AppKit's.
    unsafe fn window<'a>(ns_window: *mut std::ffi::c_void) -> &'a NSWindow {
        unsafe { &*ns_window.cast::<NSWindow>() }
    }

    fn display_id(screen: &NSScreen) -> Option<u32> {
        let key = NSString::from_str("NSScreenNumber");
        screen
            .deviceDescription()
            .objectForKey(&key)
            .and_then(|value| value.downcast::<NSNumber>().ok())
            .map(|number| number.unsignedIntValue())
    }

    /// Every screen, in points, the main one marked. Main thread.
    pub fn screens() -> Result<Vec<ui_core::host::Screen>> {
        let mtm = MainThreadMarker::new().ok_or_else(|| anyhow!("not on the main thread"))?;
        let main = NSScreen::mainScreen(mtm).and_then(|screen| display_id(&screen));
        Ok(NSScreen::screens(mtm)
            .iter()
            .filter_map(|screen| {
                let id = display_id(&screen)?;
                let frame = screen.frame();
                Some(ui_core::host::Screen {
                    id: ui_core::host::Handle(u64::from(id)),
                    bounds: ui_core::host::Rect {
                        x: frame.origin.x as f32,
                        y: frame.origin.y as f32,
                        width: frame.size.width as f32,
                        height: frame.size.height as f32,
                    },
                    scale: screen.backingScaleFactor() as f32,
                    primary: main == Some(id),
                })
            })
            .collect())
    }

    /// The display, its scale and the display-local rectangle a region
    /// names; the whole main screen without one. Main thread.
    pub fn capture_target(
        region: Option<ui_core::host::ScreenRegion>,
    ) -> Result<(u32, f64, PickedRect)> {
        let mtm = MainThreadMarker::new().ok_or_else(|| anyhow!("not on the main thread"))?;
        let screens = NSScreen::screens(mtm);
        let screen = match region {
            Some(region) => screens
                .iter()
                .find(|screen| display_id(screen).map(u64::from) == Some(region.screen.0))
                .ok_or_else(|| anyhow!("no such screen"))?,
            None => NSScreen::mainScreen(mtm).ok_or_else(|| anyhow!("no screen"))?,
        };
        let id = display_id(&screen).ok_or_else(|| anyhow!("no display id for the screen"))?;
        let frame = screen.frame();
        let rect = match region {
            Some(region) => PickedRect {
                x: f64::from(region.rect.x),
                y: f64::from(region.rect.y),
                width: f64::from(region.rect.width),
                height: f64::from(region.rect.height),
            },
            None => PickedRect {
                x: 0.0,
                y: 0.0,
                width: frame.size.width,
                height: frame.size.height,
            },
        };
        Ok((id, screen.backingScaleFactor(), rect))
    }

    /// Cover the screen under the pointer, above the menu bar. Main thread.
    /// Returns that screen's id and scale and the window's number.
    pub fn cover_pointer_screen(ns_window: *mut std::ffi::c_void) -> Result<(u32, f64, u32)> {
        let mtm = MainThreadMarker::new().ok_or_else(|| anyhow!("not on the main thread"))?;
        let mouse = NSEvent::mouseLocation();
        let screens = NSScreen::screens(mtm);
        let screen = screens
            .iter()
            .find(|screen| {
                let f = screen.frame();
                mouse.x >= f.origin.x
                    && mouse.x < f.origin.x + f.size.width
                    && mouse.y >= f.origin.y
                    && mouse.y < f.origin.y + f.size.height
            })
            .or_else(|| NSScreen::mainScreen(mtm))
            .ok_or_else(|| anyhow!("no screen"))?;
        let display_id =
            display_id(&screen).ok_or_else(|| anyhow!("no display id for the screen"))?;
        let window = unsafe { window(ns_window) };
        // AppKit constrains a titled panel to the visible frame (excluding
        // the Dock and menu bar). Apply the full frame after configure has
        // removed the title and after GPUI releases its mutable App borrow.
        let frame = screen.frame();
        let retained = unsafe { Retained::retain(ns_window.cast::<NSWindow>()) }
            .ok_or_else(|| anyhow!("missing capture window"))?;
        let pointer = Retained::into_raw(retained) as usize;
        dispatch::Queue::main().exec_async(move || {
            if let Some(panel) = unsafe { Retained::from_raw(pointer as *mut NSWindow) } {
                panel.setLevel(CAPTURE_LEVEL);
                panel.setFrame_display(frame, true);
            }
        });
        Ok((
            display_id,
            screen.backingScaleFactor(),
            window.windowNumber() as u32,
        ))
    }

    type Shot = Result<Vec<u8>, HostError>;
    type Reply = Arc<Mutex<Option<tokio::sync::oneshot::Sender<Shot>>>>;

    fn answer(reply: &Reply, result: Shot) {
        if let Some(tx) = reply.lock().ok().and_then(|mut tx| tx.take()) {
            let _ = tx.send(result);
        }
    }

    fn capture_error(operation: &str, error: Option<&NSError>) -> HostError {
        if let Some(error) = error {
            // SCStreamErrorUserDeclined. A detached display, internal error
            // or missing callback must never send the user to Settings.
            if error.code() == -3801
                && error.domain().to_string() == "com.apple.ScreenCaptureKit.SCStreamErrorDomain"
            {
                return HostError::Denied;
            }
            HostError::Io(format!("{operation}: {}", error.localizedDescription()))
        } else {
            HostError::Io(format!("{operation}: unknown error"))
        }
    }

    fn with_content(
        handler: impl Fn(Result<&SCShareableContent, HostError>) + Send + Sync + 'static,
    ) {
        let block = RcBlock::new(
            move |content: *mut SCShareableContent, error: *mut NSError| {
                handler(
                    unsafe { content.as_ref() }
                        .ok_or_else(|| capture_error("list the screen", unsafe { error.as_ref() })),
                );
            },
        );
        unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&block) };
    }

    pub fn probe() -> tokio::sync::oneshot::Receiver<Result<(), HostError>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let tx = Mutex::new(Some(tx));
        with_content(move |result| {
            if let Some(tx) = tx.lock().ok().and_then(|mut tx| tx.take()) {
                let _ = tx.send(result.map(|_| ()));
            }
        });
        rx
    }

    fn encode(image: &CGImage, preview: bool) -> Result<Vec<u8>> {
        let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), image);
        if preview {
            // Keep text readable but retry a noisy frame at a lower quality if needed.
            for quality in [0.80, 0.55, 0.35] {
                let factor = NSNumber::new_f64(quality);
                let properties = NSDictionary::from_slices(
                    &[unsafe { objc2_app_kit::NSImageCompressionFactor }],
                    &[factor.as_ref() as &objc2::runtime::AnyObject],
                );
                let data = unsafe {
                    rep.representationUsingType_properties(NSBitmapImageFileType::JPEG, &properties)
                }
                .ok_or_else(|| anyhow!("encode the screen frame"))?;
                if data.len() <= 2 * 1024 * 1024 {
                    return Ok(data.to_vec());
                }
            }
            return Err(anyhow!("screen frame exceeds the mobile limit"));
        }
        let data = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
        }
        .ok_or_else(|| anyhow!("encode the screenshot"))?;
        Ok(data.to_vec())
    }

    /// A single frame of `rect` on the screen, without the excluded windows.
    pub async fn screenshot(screen: ScreenInfo, rect: PickedRect) -> Shot {
        let result = start_screenshot(screen, rect)
            .await
            .map_err(|_| HostError::Disconnected)?;
        if matches!(result, Err(HostError::Denied)) {
            crate::host::edge::native::request_screen_access_once();
        }
        result
    }

    /// Start the capture. The blocks live only here (the system keeps its own
    /// copies), so the caller's future stays sendable.
    fn start_screenshot(
        screen: ScreenInfo,
        rect: PickedRect,
    ) -> tokio::sync::oneshot::Receiver<Shot> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let reply: Reply = Arc::new(Mutex::new(Some(tx)));
        with_content(move |result| {
            let content = match result {
                Ok(content) => content,
                Err(error) => return answer(&reply, Err(error)),
            };
            let displays = unsafe { content.displays() };
            let Some(display) = displays
                .iter()
                .find(|d| unsafe { d.displayID() } == screen.display_id)
            else {
                return answer(
                    &reply,
                    Err(HostError::StaleHandle(ui_core::host::Handle(u64::from(
                        screen.display_id,
                    )))),
                );
            };
            let excluded: Vec<Retained<SCWindow>> = unsafe { content.windows() }
                .iter()
                .filter(|w| screen.excluded.contains(&unsafe { w.windowID() }))
                .collect();
            let excluded = NSArray::from_retained_slice(&excluded);
            let filter = unsafe {
                SCContentFilter::initWithDisplay_excludingWindows(
                    SCContentFilter::alloc(),
                    &display,
                    &excluded,
                )
            };
            let config = unsafe { SCStreamConfiguration::new() };
            let (width, height) = pixel_size(rect, screen.scale);
            unsafe {
                config.setSourceRect(CGRect::new(
                    CGPoint::new(rect.x, rect.y),
                    CGSize::new(rect.width, rect.height),
                ));
                config.setWidth(width);
                config.setHeight(height);
                config.setShowsCursor(screen.preview);
            }
            let done = {
                let reply = reply.clone();
                RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
                    let result = match unsafe { image.as_ref() } {
                        Some(image) => encode(image, screen.preview)
                            .map_err(|error| HostError::Io(error.to_string())),
                        None => Err(capture_error("capture the region", unsafe {
                            error.as_ref()
                        })),
                    };
                    answer(&reply, result);
                })
            };
            unsafe {
                SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
                    &filter,
                    &config,
                    Some(&done),
                );
            }
        });
        rx
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_user_declined_in_the_capture_domain_is_permission_denied() {
            let classify = |domain: &str, code| {
                let error = unsafe {
                    NSError::errorWithDomain_code_userInfo(&NSString::from_str(domain), code, None)
                };
                capture_error("list", Some(&error))
            };
            let domain = "com.apple.ScreenCaptureKit.SCStreamErrorDomain";
            assert_eq!(classify(domain, -3801), HostError::Denied);
            assert!(matches!(classify(domain, -3811), HostError::Io(_)));
            assert!(matches!(classify("other", -3801), HostError::Io(_)));
            assert!(matches!(capture_error("list", None), HostError::Io(_)));
        }
    }
}
