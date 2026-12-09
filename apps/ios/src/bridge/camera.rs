//! The back camera reading QR codes (the SwiftUI app's QRScannerView.swift
//! and `CameraPermission`).
//!
//! # API
//!
//! - [`CameraAccess`]: the camera permission as the pairing screen needs it,
//!   [`CameraAccess::permission`] read again when the app returns, and
//!   [`CameraAccess::request`] to ask. [`camera_access`] is the phone's (or the
//!   `-ChroCamera` launch option's fixed answer).
//! - [`QrScanner::new`] opens a viewfinder on the back camera, reading `.qr`
//!   codes only; each distinct payload arrives once on the receiver it
//!   returns (with a success haptic). [`QrScanner::element`] places the
//!   viewfinder (rounded 12pt, with the square reticle) in a layout;
//!   [`QrScanner::set_running`] pauses the capture session, and a paused
//!   scanner reports a code it saw before again once it runs.
//!
//! Without a camera (macOS, the simulator) the permission is
//! [`CameraPermission::Unavailable`] and the scanner shows nothing.
use super::native::NativeSlot;
use futures::channel::mpsc::{self, UnboundedReceiver};
use futures::future::LocalBoxFuture;
use gpui::IntoElement;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraPermission {
    Undetermined,
    Granted,
    Denied,
    /// The device has no camera.
    Unavailable,
}

impl CameraPermission {
    /// `-ChroCamera <state>` values.
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "undetermined" => Self::Undetermined,
            "granted" => Self::Granted,
            "denied" => Self::Denied,
            "unavailable" => Self::Unavailable,
            _ => return None,
        })
    }
}

/// Reads and asks for the camera permission.
pub trait CameraAccess {
    fn permission(&self) -> CameraPermission;
    /// Asks (the system shows its alert the first time) and resolves to the
    /// permission after the answer.
    fn request(&self) -> LocalBoxFuture<'static, CameraPermission>;
}

/// A permission that stays as it is told (launch options and tests).
pub struct FixedCamera(pub CameraPermission);

impl CameraAccess for FixedCamera {
    fn permission(&self) -> CameraPermission {
        self.0
    }

    fn request(&self) -> LocalBoxFuture<'static, CameraPermission> {
        let permission = self.0;
        Box::pin(async move { permission })
    }
}

/// The phone's camera permission, or the launch options' stand-in.
pub fn camera_access(fixed: Option<CameraPermission>) -> Rc<dyn CameraAccess> {
    match fixed {
        Some(permission) => Rc::new(FixedCamera(permission)),
        None => Rc::new(SystemCamera),
    }
}

/// The device's camera through AVFoundation.
pub struct SystemCamera;

#[cfg(not(target_os = "ios"))]
impl CameraAccess for SystemCamera {
    fn permission(&self) -> CameraPermission {
        CameraPermission::Unavailable
    }

    fn request(&self) -> LocalBoxFuture<'static, CameraPermission> {
        Box::pin(async { CameraPermission::Unavailable })
    }
}

/// The viewfinder and the capture session reading QR codes.
pub struct QrScanner {
    slot: NativeSlot,
    #[cfg(target_os = "ios")]
    capture: uikit::Capture,
}

impl QrScanner {
    /// Opens the back camera; codes arrive on the receiver, each distinct
    /// one once while the scanner runs.
    pub fn new(window: &gpui::Window) -> (Self, UnboundedReceiver<String>) {
        let (codes, received) = mpsc::unbounded();
        #[cfg(target_os = "ios")]
        {
            let (capture, slot) = uikit::Capture::open(codes, window);
            (Self { slot, capture }, received)
        }
        #[cfg(not(target_os = "ios"))]
        {
            let _ = (codes, window);
            let slot = NativeSlot::new(Box::new(super::native::NoView));
            (Self { slot }, received)
        }
    }

    /// The viewfinder, filling the bounds it is given.
    pub fn element(&self) -> impl IntoElement {
        self.slot.element()
    }

    /// Runs or pauses the capture session. Running again forgets the last
    /// code, so the same QR can be read after a failure.
    pub fn set_running(&self, running: bool) {
        #[cfg(target_os = "ios")]
        self.capture.set_running(running);
        #[cfg(not(target_os = "ios"))]
        let _ = running;
    }
}

#[cfg(target_os = "ios")]
impl CameraAccess for SystemCamera {
    fn permission(&self) -> CameraPermission {
        uikit::permission()
    }

    fn request(&self) -> LocalBoxFuture<'static, CameraPermission> {
        Box::pin(uikit::request())
    }
}

#[cfg(target_os = "ios")]
mod uikit {
    use super::CameraPermission;
    use crate::bridge::native::{host_view, main_thread, ClippedView, NativeSlot, NoView};
    use block2::RcBlock;
    use dispatch2::DispatchQueue;
    use futures::channel::{mpsc::UnboundedSender, oneshot};
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, ProtocolObject};
    use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
    use objc2_av_foundation::{
        AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput,
        AVCaptureMetadataOutput, AVCaptureMetadataOutputObjectsDelegate, AVCaptureSession,
        AVCaptureVideoPreviewLayer, AVLayerVideoGravityResizeAspectFill, AVMediaTypeVideo,
        AVMetadataMachineReadableCodeObject, AVMetadataObject, AVMetadataObjectTypeQRCode,
    };
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_foundation::{NSArray, NSObject, NSObjectProtocol};
    use objc2_ui_kit::{
        UIColor, UINotificationFeedbackGenerator, UINotificationFeedbackType, UIView,
    };
    use std::cell::RefCell;

    pub(super) fn permission() -> CameraPermission {
        let Some(video) = (unsafe { AVMediaTypeVideo }) else {
            return CameraPermission::Unavailable;
        };
        if unsafe { AVCaptureDevice::defaultDeviceWithMediaType(video) }.is_none() {
            return CameraPermission::Unavailable;
        }
        match unsafe { AVCaptureDevice::authorizationStatusForMediaType(video) } {
            AVAuthorizationStatus::Authorized => CameraPermission::Granted,
            AVAuthorizationStatus::NotDetermined => CameraPermission::Undetermined,
            _ => CameraPermission::Denied,
        }
    }

    pub(super) async fn request() -> CameraPermission {
        let Some(video) = (unsafe { AVMediaTypeVideo }) else {
            return CameraPermission::Unavailable;
        };
        let (answered, answer) = oneshot::channel::<()>();
        let answered = std::sync::Mutex::new(Some(answered));
        // Called on an arbitrary queue; the permission is read again on the main thread.
        let handler = RcBlock::new(move |_: Bool| {
            if let Some(answered) = answered.lock().ok().and_then(|mut a| a.take()) {
                let _ = answered.send(());
            }
        });
        unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(video, &handler) };
        let _ = answer.await;
        permission()
    }

    pub(super) struct DelegateState {
        codes: UnboundedSender<String>,
        last: RefCell<Option<String>>,
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements; the delegate is
        // only called on the main queue (see `setMetadataObjectsDelegate`).
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "ChroQrScannerDelegate"]
        #[ivars = DelegateState]
        pub(super) struct ScannerDelegate;

        unsafe impl NSObjectProtocol for ScannerDelegate {}

        unsafe impl AVCaptureMetadataOutputObjectsDelegate for ScannerDelegate {
            #[unsafe(method(captureOutput:didOutputMetadataObjects:fromConnection:))]
            fn did_output(
                &self,
                _output: &AVCaptureMetadataOutput,
                objects: &NSArray<AVMetadataObject>,
                _connection: &AVCaptureConnection,
            ) {
                let Some(code) = objects
                    .firstObject()
                    .and_then(|o| o.downcast::<AVMetadataMachineReadableCodeObject>().ok())
                    .and_then(|o| unsafe { o.stringValue() })
                    .map(|s| s.to_string())
                else {
                    return;
                };
                let state = self.ivars();
                if state.last.borrow().as_deref() == Some(code.as_str()) {
                    return;
                }
                *state.last.borrow_mut() = Some(code.clone());
                let feedback = UINotificationFeedbackGenerator::new(self.mtm());
                feedback.notificationOccurred(UINotificationFeedbackType::Success);
                let _ = state.codes.unbounded_send(code);
            }
        }
    );

    impl ScannerDelegate {
        fn new(codes: UnboundedSender<String>, mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(DelegateState {
                codes,
                last: RefCell::new(None),
            });
            unsafe { msg_send![super(this), init] }
        }
    }

    /// The capture session, touched only on its serial queue.
    struct Session(Retained<AVCaptureSession>);
    // SAFETY: AVCaptureSession is thread-safe for the calls made here, and
    // they are all made on one serial queue (as Apple's samples do).
    unsafe impl Send for Session {}

    pub(super) struct Capture {
        session: Retained<AVCaptureSession>,
        queue: dispatch2::DispatchRetained<DispatchQueue>,
        delegate: Retained<ScannerDelegate>,
    }

    impl Capture {
        pub(super) fn open(
            codes: UnboundedSender<String>,
            window: &gpui::Window,
        ) -> (Self, NativeSlot) {
            let mtm = main_thread();
            let session = unsafe { AVCaptureSession::new() };
            let queue = DispatchQueue::new("chro.qr-scanner", None);
            let delegate = ScannerDelegate::new(codes, mtm);
            let capture = Self {
                session: session.clone(),
                queue,
                delegate,
            };
            capture.configure();
            let Some(host) = host_view(window) else {
                return (capture, NativeSlot::new(Box::new(NoView)));
            };
            let view = viewfinder(&session, mtm);
            let slot = NativeSlot::new(Box::new(ClippedView::new(
                host,
                view,
                Some(Box::new(layout)),
            )));
            (capture, slot)
        }

        /// The back camera in, QR codes out, delivered on the main queue.
        fn configure(&self) {
            let session = Session(self.session.clone());
            let delegate = ProtocolObject::from_retained(self.delegate.clone());
            let delegate = DelegateHandle(delegate);
            self.queue.exec_async(move || {
                let (session, delegate) = (session, delegate);
                let session = &session.0;
                let Some(video) = (unsafe { AVMediaTypeVideo }) else {
                    return;
                };
                let Some(device) = (unsafe { AVCaptureDevice::defaultDeviceWithMediaType(video) })
                else {
                    return;
                };
                let Ok(input) =
                    (unsafe { AVCaptureDeviceInput::deviceInputWithDevice_error(&device) })
                else {
                    return;
                };
                unsafe {
                    if !session.canAddInput(&input) {
                        return;
                    }
                    session.beginConfiguration();
                    session.addInput(&input);
                    let output = AVCaptureMetadataOutput::new();
                    if session.canAddOutput(&output) {
                        session.addOutput(&output);
                        output.setMetadataObjectsDelegate_queue(
                            Some(&delegate.0),
                            Some(DispatchQueue::main()),
                        );
                        let available = output.availableMetadataObjectTypes();
                        let qr = AVMetadataObjectTypeQRCode;
                        let types = if available.containsObject(qr) {
                            NSArray::from_slice(&[qr])
                        } else {
                            NSArray::new()
                        };
                        output.setMetadataObjectTypes(Some(&types));
                    }
                    session.commitConfiguration();
                    session.startRunning();
                }
            });
        }

        pub(super) fn set_running(&self, running: bool) {
            if running {
                *self.delegate.ivars().last.borrow_mut() = None;
            }
            let session = Session(self.session.clone());
            self.queue.exec_async(move || unsafe {
                let session = session;
                let session = &session.0;
                if running && !session.isRunning() && session.inputs().count() > 0 {
                    session.startRunning();
                }
                if !running && session.isRunning() {
                    session.stopRunning();
                }
            });
        }
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            self.set_running(false);
        }
    }

    struct DelegateHandle(Retained<ProtocolObject<dyn AVCaptureMetadataOutputObjectsDelegate>>);
    // SAFETY: only handed to AVFoundation, which calls it on the main queue.
    unsafe impl Send for DelegateHandle {}

    /// The camera's picture filling a rounded square, with the reticle over it.
    fn viewfinder(session: &AVCaptureSession, mtm: MainThreadMarker) -> Retained<UIView> {
        let view = UIView::new(mtm);
        view.setUserInteractionEnabled(false);
        view.setBackgroundColor(Some(&UIColor::blackColor()));
        let layer = view.layer();
        layer.setCornerRadius(12.);
        layer.setMasksToBounds(true);
        let preview = unsafe { AVCaptureVideoPreviewLayer::layerWithSession(session) };
        if let Some(fill) = unsafe { AVLayerVideoGravityResizeAspectFill } {
            unsafe { preview.setVideoGravity(fill) };
        }
        layer.addSublayer(&preview);
        let reticle = UIView::new(mtm);
        let ring = reticle.layer();
        ring.setBorderWidth(3.);
        let white = UIColor::colorWithWhite_alpha(1., 0.9);
        let color = unsafe { white.CGColor() };
        ring.setBorderColor(Some(&color));
        ring.setCornerRadius(14.);
        view.addSubview(&reticle);
        view
    }

    /// The preview fills the view; the reticle is 62% of its shorter side, centred.
    fn layout(view: &UIView, size: CGSize) {
        let layer = view.layer();
        if let Some(sublayers) = unsafe { layer.sublayers() } {
            if let Some(preview) = sublayers.firstObject() {
                preview.setFrame(CGRect::new(CGPoint::ZERO, size));
            }
        }
        let side = size.width.min(size.height) * 0.62;
        if let Some(reticle) = view.subviews().firstObject() {
            reticle.setFrame(CGRect::new(
                CGPoint::new((size.width - side) / 2., (size.height - side) / 2.),
                CGSize::new(side, side),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_launch_options_camera_states() {
        assert_eq!(
            CameraPermission::parse("denied"),
            Some(CameraPermission::Denied)
        );
        assert_eq!(
            CameraPermission::parse("granted"),
            Some(CameraPermission::Granted)
        );
        assert_eq!(CameraPermission::parse("x"), None);
    }
}
