use super::markup::{attachment, fit, Ink};
use super::PickedPhoto;
use crate::bridge::native::{main_thread, presenting_controller};
use block2::RcBlock;
use futures::channel::oneshot;
use gpui::{App, Task, Window};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadOnly};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGLineCap, CGLineJoin};
use objc2_foundation::{NSArray, NSData, NSObject, NSObjectProtocol, NSString};
use objc2_ui_kit::{
    UIActivityViewController, UIBezierPath, UIButton, UIButtonType, UIColor, UIControlEvents,
    UIControlState, UIGestureRecognizerState, UIGraphicsImageRenderer,
    UIGraphicsImageRendererContext, UIGraphicsImageRendererFormat, UIImage, UIImageView,
    UIModalPresentationStyle, UIPanGestureRecognizer, UIResponder, UIScrollView,
    UIScrollViewContentInsetAdjustmentBehavior, UIScrollViewDelegate, UIView, UIViewController,
};
use std::cell::RefCell;
use std::ptr::NonNull;

fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
}

define_class!(
    // SAFETY: The transparent overlay is drawn on UIKit's main thread.
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ChroImageInk"]
    #[ivars = RefCell<Ink>]
    struct Overlay;

    impl Overlay {
        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: CGRect) {
            self.paint(self.bounds().size);
        }
    }
);

impl Overlay {
    fn paint(&self, size: CGSize) {
        let ink = self.ivars().borrow();
        let point = |&(x, y): &(f64, f64)| CGPoint::new(x * size.width, y * size.height);
        UIColor::redColor().setStroke();
        for stroke in ink.strokes.iter().chain([&ink.active]) {
            let Some(first) = stroke.first() else {
                continue;
            };
            let path = UIBezierPath::bezierPath();
            path.setLineWidth(3. * size.width / self.bounds().size.width);
            path.setLineCapStyle(CGLineCap::Round);
            path.setLineJoinStyle(CGLineJoin::Round);
            path.moveToPoint(point(first));
            for p in stroke {
                path.addLineToPoint(point(p));
            }
            path.stroke();
        }
    }
}

struct State {
    source: Retained<UIImage>,
    scroll: Retained<UIScrollView>,
    image: Retained<UIImageView>,
    overlay: Retained<Overlay>,
    pen: Retained<UIPanGestureRecognizer>,
    close: Retained<UIButton>,
    share: Retained<UIButton>,
    draw: Retained<UIButton>,
    undo: Retained<UIButton>,
    attach: Retained<UIButton>,
    result: RefCell<Option<oneshot::Sender<Option<PickedPhoto>>>>,
}

define_class!(
    // SAFETY: UIKit owns the presented controller. The scroll delegate and
    // target-action references are non-retaining, all callbacks main-thread.
    #[unsafe(super(UIViewController, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ChroImageViewer"]
    #[ivars = State]
    struct Viewer;

    unsafe impl NSObjectProtocol for Viewer {}

    unsafe impl UIScrollViewDelegate for Viewer {
        #[unsafe(method_id(viewForZoomingInScrollView:))]
        fn zoom_view(&self, _scroll: &UIScrollView) -> Option<Retained<UIView>> {
            Some(Retained::into_super(self.ivars().image.clone()))
        }

        #[unsafe(method(scrollViewDidZoom:))]
        fn did_zoom(&self, scroll: &UIScrollView) {
            let area = scroll.bounds().size;
            let size = scroll.contentSize();
            self.ivars().image.setCenter(CGPoint::new(
                area.width.max(size.width) / 2.,
                area.height.max(size.height) / 2.,
            ));
        }
    }

    impl Viewer {
        #[unsafe(method(viewDidLayoutSubviews))]
        fn layout(&self) {
            unsafe {
                let _: () = msg_send![super(self), viewDidLayoutSubviews];
            }
            let Some(view) = self.view() else { return };
            let s = self.ivars();
            let safe = view.safeAreaInsets();
            let size = view.bounds().size;
            let w = size.width;
            let bottom = size.height - safe.bottom - 48.;
            let top = safe.top + 48.;
            s.close.setFrame(rect(8., safe.top, 72., 48.));
            s.share.setFrame(rect(w - 132., safe.top, 124., 48.));
            s.draw.setFrame(rect(8., bottom, 94., 48.));
            s.undo.setFrame(rect(102., bottom, 72., 48.));
            s.attach.setFrame(rect(w - 96., bottom, 88., 48.));
            let frame = rect(0., top, w, bottom - top);
            if bottom <= top || w <= 0. || s.scroll.frame() == frame {
                return;
            }
            s.scroll.setZoomScale(1.);
            s.scroll.setFrame(frame);
            let src = unsafe { s.source.size() };
            let (width, height) = fit((src.width, src.height), (w, bottom - top));
            s.image.setFrame(rect(0., 0., width, height));
            s.overlay.setFrame(s.image.bounds());
            s.overlay.setNeedsDisplay();
            s.scroll.setContentSize(s.image.bounds().size);
            self.scrollViewDidZoom(&s.scroll);
        }

        #[unsafe(method(togglePen))]
        fn toggle_pen(&self) {
            let s = self.ivars();
            let enabled = !s.pen.isEnabled();
            s.pen.setEnabled(enabled);
            s.scroll
                .panGestureRecognizer()
                .setMinimumNumberOfTouches(if enabled { 2 } else { 1 });
            title(&s.draw, if enabled { "Pan" } else { "Draw" });
        }

        #[unsafe(method(mark:))]
        fn mark(&self, pen: &UIPanGestureRecognizer) {
            let s = self.ivars();
            let p = pen.locationInView(Some(&s.overlay));
            let size = s.overlay.bounds().size;
            let mut ink = s.overlay.ivars().borrow_mut();
            let state: UIGestureRecognizerState = unsafe { msg_send![pen, state] };
            match state {
                UIGestureRecognizerState::Began => {
                    // The pan only begins after UIKit's movement threshold.
                    let delta = pen.translationInView(Some(&s.overlay));
                    ink.active.clear();
                    ink.push((p.x - delta.x, p.y - delta.y), (size.width, size.height));
                    ink.push((p.x, p.y), (size.width, size.height));
                }
                UIGestureRecognizerState::Changed => {
                    ink.push((p.x, p.y), (size.width, size.height))
                }
                UIGestureRecognizerState::Ended => {
                    ink.push((p.x, p.y), (size.width, size.height));
                    ink.finish();
                    s.undo.setEnabled(true);
                }
                _ => ink.active.clear(),
            }
            s.overlay.setNeedsDisplay();
        }

        #[unsafe(method(undoStroke))]
        fn undo(&self) {
            let s = self.ivars();
            let mut ink = s.overlay.ivars().borrow_mut();
            ink.undo();
            s.undo.setEnabled(!ink.strokes.is_empty());
            s.overlay.setNeedsDisplay();
        }

        #[unsafe(method(shareImage))]
        fn share(&self) {
            let image = self.export();
            let items = NSArray::<AnyObject>::from_slice(&[&image]);
            // SAFETY: UIImage is a supported activity item.
            let sheet = unsafe {
                UIActivityViewController::initWithActivityItems_applicationActivities(
                    UIActivityViewController::alloc(main_thread()),
                    &items,
                    None,
                )
            };
            if let Some(popover) = sheet.popoverPresentationController() {
                popover.setSourceView(Some(&self.ivars().share));
                popover.setSourceRect(self.ivars().share.bounds());
            }
            self.presentViewController_animated_completion(&sheet, true, None);
        }

        #[unsafe(method(attachImage))]
        fn attach(&self) {
            if let Some(data) = self.export().png_representation() {
                self.finish(Some(attachment(data.to_vec())));
            } else {
                title(&self.ivars().attach, "Retry");
            }
        }

        #[unsafe(method(closeImage))]
        fn close(&self) {
            self.finish(None);
        }
    }
);

impl Viewer {
    fn finish(&self, photo: Option<PickedPhoto>) {
        if let Some(sender) = self.ivars().result.borrow_mut().take() {
            self.dismissViewControllerAnimated_completion(true, None);
            let _ = sender.send(photo);
        }
    }

    fn export(&self) -> Retained<UIImage> {
        let s = self.ivars();
        if s.overlay.ivars().borrow().strokes.is_empty() {
            return s.source.clone();
        }
        let size = unsafe { s.source.size() };
        let format = UIGraphicsImageRendererFormat::new();
        format.setScale(1.);
        let renderer = UIGraphicsImageRenderer::initWithSize_format(
            UIGraphicsImageRenderer::alloc(),
            size,
            &format,
        );
        let source = s.source.clone();
        let overlay = s.overlay.clone();
        let actions = RcBlock::new(move |_: NonNull<UIGraphicsImageRendererContext>| {
            source.drawInRect(rect(0., 0., size.width, size.height));
            overlay.paint(size);
        });
        // SAFETY: renderer runs the block synchronously in its graphics context.
        unsafe { renderer.imageWithActions(RcBlock::as_ptr(&actions)) }
    }
}

fn title(button: &UIButton, text: &str) {
    button.setTitle_forState(Some(&NSString::from_str(text)), UIControlState::Normal);
}

fn button(text: &str) -> Retained<UIButton> {
    let b = UIButton::buttonWithType(UIButtonType::System, main_thread());
    title(&b, text);
    b.setTitleColor_forState(Some(&UIColor::whiteColor()), UIControlState::Normal);
    b
}

pub(super) fn present(
    bytes: &[u8],
    allow_attach: bool,
    window: &Window,
    cx: &mut App,
) -> Option<Task<Option<PickedPhoto>>> {
    let mtm = main_thread();
    let presenter = presenting_controller(window)?;
    let source = UIImage::imageWithData(&NSData::with_bytes(bytes))?;
    let size = unsafe { source.size() };
    if size.width <= 0. || size.height <= 0. {
        return None;
    }
    let (sender, receiver) = oneshot::channel();
    let overlay = Overlay::alloc(mtm).set_ivars(RefCell::new(Ink::default()));
    let overlay: Retained<Overlay> =
        unsafe { msg_send![super(overlay), initWithFrame: CGRect::default()] };
    overlay.setOpaque(false);
    let viewer = Viewer::alloc(mtm).set_ivars(State {
        image: UIImageView::initWithImage(UIImageView::alloc(mtm), Some(&source)),
        source,
        overlay,
        scroll: UIScrollView::new(mtm),
        pen: unsafe {
            UIPanGestureRecognizer::initWithTarget_action(
                UIPanGestureRecognizer::alloc(mtm),
                None,
                None,
            )
        },
        close: button("Close"),
        share: button("Share / Save"),
        draw: button("Draw"),
        undo: button("Undo"),
        attach: button("Attach"),
        result: RefCell::new(Some(sender)),
    });
    let viewer: Retained<Viewer> = unsafe { msg_send![super(viewer), init] };
    viewer.setModalPresentationStyle(UIModalPresentationStyle::FullScreen);
    let view = viewer.view()?;
    view.setBackgroundColor(Some(&UIColor::blackColor()));
    let s = viewer.ivars();
    view.addSubview(&s.scroll);
    s.scroll
        .setContentInsetAdjustmentBehavior(UIScrollViewContentInsetAdjustmentBehavior::Never);
    s.scroll.setMaximumZoomScale(8.);
    s.scroll.addSubview(&s.image);
    s.image.setUserInteractionEnabled(true);
    s.image.addSubview(&s.overlay);
    s.pen.setMaximumNumberOfTouches(1);
    s.pen.setEnabled(false);
    s.overlay.addGestureRecognizer(&s.pen);
    s.undo.setEnabled(false);
    s.attach.setHidden(!allow_attach);
    // SAFETY: selectors below match the methods declared on Viewer.
    unsafe {
        s.scroll
            .setDelegate(Some(ProtocolObject::from_ref(&*viewer)));
        s.pen.addTarget_action(&viewer, sel!(mark:));
    }
    for (control, action) in [
        (&s.close, sel!(closeImage)),
        (&s.share, sel!(shareImage)),
        (&s.draw, sel!(togglePen)),
        (&s.undo, sel!(undoStroke)),
        (&s.attach, sel!(attachImage)),
    ] {
        unsafe {
            control.addTarget_action_forControlEvents(
                Some(&viewer),
                action,
                UIControlEvents::TouchUpInside,
            );
        }
        view.addSubview(control);
    }
    presenter.presentViewController_animated_completion(&viewer, true, None);
    Some(cx.spawn(async move |_| receiver.await.ok().flatten()))
}
