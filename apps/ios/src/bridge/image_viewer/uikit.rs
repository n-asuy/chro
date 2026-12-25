use super::markup::{attachment, caption, fit, Ink};
use super::{PickedPhoto, ViewerImage};
use crate::bridge::native::{main_thread, presenting_controller};
use block2::RcBlock;
use futures::channel::oneshot;
use gpui::{App, Task, Window};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadOnly, Message};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGLineCap, CGLineJoin};
use objc2_foundation::{NSArray, NSData, NSObject, NSObjectProtocol, NSString};
use objc2_ui_kit::{
    UIActivityViewController, UIAlertAction, UIAlertActionStyle, UIAlertController,
    UIAlertControllerStyle, UIBezierPath, UIButton, UIButtonType, UIColor, UIControlEvents,
    UIControlState, UIGestureRecognizerState, UIGraphicsImageRenderer,
    UIGraphicsImageRendererContext, UIGraphicsImageRendererFormat, UIImage, UIImageView, UILabel,
    UIModalPresentationStyle, UIPanGestureRecognizer, UIResponder, UIScrollView,
    UIScrollViewContentInsetAdjustmentBehavior, UIScrollViewDelegate, UISwipeGestureRecognizer,
    UIView, UIViewContentMode, UIViewController,
};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;

#[link(name = "UIKit", kind = "framework")]
unsafe extern "C" {
    fn UIImageWriteToSavedPhotosAlbum(
        image: &UIImage,
        target: *const AnyObject,
        selector: *const c_void,
        context: *mut c_void,
    );
}

/// The round controls (`.circle`), the capsule's glyphs and the thumbnails.
const CONTROL: f64 = 40.;
const GLYPH: f64 = 36.;
const THUMB: (f64, f64) = (34., 42.);

fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
}

/// A layer property set by message, so no Core Animation binding is needed.
fn layer(view: &UIView) -> Retained<AnyObject> {
    unsafe { msg_send![view, layer] }
}

/// `.glass-d`: grey glass over the dark page, a hairline edge, round.
fn dark_glass(view: &UIView, radius: f64) {
    view.setBackgroundColor(Some(&UIColor::colorWithRed_green_blue_alpha(
        60. / 255.,
        60. / 255.,
        67. / 255.,
        0.55,
    )));
    let edge = UIColor::colorWithWhite_alpha(1., 0.12);
    let edge: *const CGColor = unsafe { msg_send![&edge, CGColor] };
    let layer = layer(view);
    unsafe {
        let _: () = msg_send![&layer, setCornerRadius: radius as CGFloat];
        let _: () = msg_send![&layer, setBorderWidth: 0.5 as CGFloat];
        let _: () = msg_send![&layer, setBorderColor: edge];
    }
}

/// An SF Symbol at a point size, medium weight.
fn symbol(name: &str, size: f64) -> Option<Retained<UIImage>> {
    unsafe {
        let configuration: Retained<AnyObject> = msg_send![
            AnyClass::get(c"UIImageSymbolConfiguration")?,
            configurationWithPointSize: size as CGFloat,
            weight: 5isize
        ];
        msg_send![
            AnyClass::get(c"UIImage")?,
            systemImageNamed: &*NSString::from_str(name),
            withConfiguration: &*configuration
        ]
    }
}

fn glyph_button(name: &str, size: f64) -> Retained<UIButton> {
    let button = UIButton::buttonWithType(UIButtonType::Custom, main_thread());
    if let Some(image) = symbol(name, size) {
        button.setImage_forState(Some(&image), UIControlState::Normal);
    }
    unsafe { button.setTintColor(Some(&UIColor::whiteColor())) };
    button
}

fn label(size: f64, semibold: bool, alpha: f64) -> Retained<UILabel> {
    let label = UILabel::new(main_thread());
    unsafe {
        let font: Retained<AnyObject> = msg_send![
            AnyClass::get(c"UIFont").expect("UIKit"),
            systemFontOfSize: size as CGFloat,
            weight: if semibold { 0.3 } else { 0. } as CGFloat
        ];
        let _: () = msg_send![&label, setFont: &*font];
        // NSTextAlignmentCenter.
        let _: () = msg_send![&label, setTextAlignment: 1isize];
    }
    unsafe { label.setTextColor(Some(&UIColor::colorWithWhite_alpha(1., alpha))) };
    label
}

/// The marks of each image, in its own coordinates; the overlay draws the
/// shown image's.
struct Marks {
    inks: RefCell<Vec<Ink>>,
    shown: Cell<usize>,
}

define_class!(
    // SAFETY: The transparent overlay is drawn on UIKit's main thread.
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ChroImageInk"]
    #[ivars = Marks]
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
        let marks = self.ivars();
        let inks = marks.inks.borrow();
        let Some(ink) = inks.get(marks.shown.get()) else {
            return;
        };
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

    fn with_ink<T>(&self, f: impl FnOnce(&mut Ink) -> T) -> T {
        let marks = self.ivars();
        f(&mut marks.inks.borrow_mut()[marks.shown.get()])
    }
}

struct State {
    sources: Vec<Retained<UIImage>>,
    names: Vec<String>,
    scroll: Retained<UIScrollView>,
    image: Retained<UIImageView>,
    overlay: Retained<Overlay>,
    pen: Retained<UIPanGestureRecognizer>,
    close: Retained<UIButton>,
    more: Retained<UIButton>,
    title: Retained<UILabel>,
    subtitle: Retained<UILabel>,
    thumbs: Retained<UIScrollView>,
    thumb_buttons: Vec<Retained<UIButton>>,
    capsule: Retained<UIView>,
    draw: Retained<UIButton>,
    save: Retained<UIButton>,
    share: Retained<UIButton>,
    allow_attach: bool,
    /// The area the image was last fitted to.
    fitted: Cell<CGRect>,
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
            let bar = safe.top + 4.;
            s.close.setFrame(rect(12., bar, CONTROL, CONTROL));
            s.more.setFrame(rect(w - 12. - CONTROL, bar, CONTROL, CONTROL));
            let middle = w - 2. * (24. + CONTROL);
            s.title.setFrame(rect(24. + CONTROL, bar + 1., middle, 20.));
            s.subtitle.setFrame(rect(24. + CONTROL, bar + 21., middle, 16.));
            let capsule_width = 3. * GLYPH + 2. * 6. + 16.;
            let capsule_top = size.height - safe.bottom - CONTROL;
            s.capsule
                .setFrame(rect((w - capsule_width) / 2., capsule_top, capsule_width, CONTROL));
            for (n, button) in [&s.draw, &s.save, &s.share].into_iter().enumerate() {
                button.setFrame(rect(8. + n as f64 * (GLYPH + 6.), 2., GLYPH, GLYPH));
            }
            let mut bottom = capsule_top - 12.;
            if s.sources.len() > 1 {
                let count = s.thumb_buttons.len() as f64;
                let strip = count * THUMB.0 + (count - 1.) * 4. + 6.;
                let width = strip.min(w - 24.);
                bottom -= THUMB.1 + 6.;
                s.thumbs.setFrame(rect((w - width) / 2., bottom, width, THUMB.1 + 6.));
                s.thumbs.setContentSize(CGSize::new(strip, THUMB.1 + 6.));
                for (n, thumb) in s.thumb_buttons.iter().enumerate() {
                    thumb.setFrame(rect(3. + n as f64 * (THUMB.0 + 4.), 3., THUMB.0, THUMB.1));
                }
                bottom -= 12.;
            }
            let top = bar + CONTROL + 8.;
            let frame = rect(0., top, w, bottom - top);
            if bottom <= top || w <= 0. || s.fitted.get() == frame {
                return;
            }
            s.fitted.set(frame);
            s.scroll.setFrame(frame);
            self.fit_image();
        }

        #[unsafe(method(togglePen))]
        fn toggle_pen(&self) {
            let s = self.ivars();
            let enabled = !s.pen.isEnabled();
            s.pen.setEnabled(enabled);
            s.scroll
                .panGestureRecognizer()
                .setMinimumNumberOfTouches(if enabled { 2 } else { 1 });
            s.draw.setBackgroundColor(enabled.then(UIColor::whiteColor).as_deref());
            let tint = if enabled {
                UIColor::blackColor()
            } else {
                UIColor::whiteColor()
            };
            unsafe { s.draw.setTintColor(Some(&tint)) };
        }

        #[unsafe(method(mark:))]
        fn mark(&self, pen: &UIPanGestureRecognizer) {
            let s = self.ivars();
            let p = pen.locationInView(Some(&s.overlay));
            let size = s.overlay.bounds().size;
            let state: UIGestureRecognizerState = unsafe { msg_send![pen, state] };
            s.overlay.with_ink(|ink| match state {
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
                }
                _ => ink.active.clear(),
            });
            s.overlay.setNeedsDisplay();
        }

        #[unsafe(method(showNext))]
        fn show_next(&self) {
            self.step(1);
        }

        #[unsafe(method(showPrevious))]
        fn show_previous(&self) {
            self.step(-1);
        }

        #[unsafe(method(pickThumb:))]
        fn pick_thumb(&self, thumb: &UIButton) {
            self.show(thumb.tag() as usize);
        }

        #[unsafe(method(saveImage))]
        fn save(&self) {
            let image = self.export();
            unsafe {
                UIImageWriteToSavedPhotosAlbum(
                    &image,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                );
            }
            if let Some(done) = symbol("checkmark", 17.) {
                self.ivars()
                    .save
                    .setImage_forState(Some(&done), UIControlState::Normal);
            }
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

        #[unsafe(method(showMore))]
        fn show_more(&self) {
            self.present_more();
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

    fn shown(&self) -> usize {
        self.ivars().overlay.ivars().shown.get()
    }

    /// Fits the shown image to the scroll view, unzoomed and centred.
    fn fit_image(&self) {
        let s = self.ivars();
        let area = s.scroll.bounds().size;
        if area.width <= 0. || area.height <= 0. {
            return;
        }
        s.scroll.setZoomScale(1.);
        let source = unsafe { s.sources[self.shown()].size() };
        let (width, height) = fit((source.width, source.height), (area.width, area.height));
        s.image.setFrame(rect(0., 0., width, height));
        s.overlay.setFrame(s.image.bounds());
        s.overlay.setNeedsDisplay();
        s.scroll.setContentSize(s.image.bounds().size);
        self.scrollViewDidZoom(&s.scroll);
    }

    /// Moves by `delta` images, unless zoomed in or drawing.
    fn step(&self, delta: isize) {
        let s = self.ivars();
        if s.pen.isEnabled() || s.scroll.zoomScale() > 1.01 {
            return;
        }
        let next = self.shown() as isize + delta;
        if (0..s.sources.len() as isize).contains(&next) {
            self.show(next as usize);
        }
    }

    fn show(&self, index: usize) {
        let s = self.ivars();
        let Some(source) = s.sources.get(index) else {
            return;
        };
        s.overlay.ivars().shown.set(index);
        s.image.setImage(Some(source));
        let pixels = unsafe { source.size() };
        let scale = unsafe { source.scale() };
        s.title.setText(Some(&NSString::from_str(&s.names[index])));
        s.subtitle.setText(Some(&NSString::from_str(&caption(
            (pixels.width * scale, pixels.height * scale),
            index,
            s.sources.len(),
        ))));
        for (n, thumb) in s.thumb_buttons.iter().enumerate() {
            let on = n == index;
            thumb.setAlpha(if on { 1. } else { 0.55 });
            let layer = layer(thumb);
            unsafe {
                let _: () = msg_send![&layer, setBorderWidth: if on { 2. } else { 0. } as CGFloat];
            }
        }
        if let Some(save) = symbol("square.and.arrow.down", 17.) {
            s.save
                .setImage_forState(Some(&save), UIControlState::Normal);
        }
        self.fit_image();
    }

    /// The "…": undo the last mark and, from a composer, attach the image.
    fn present_more(&self) {
        let s = self.ivars();
        let sheet = UIAlertController::alertControllerWithTitle_message_preferredStyle(
            None,
            None,
            UIAlertControllerStyle::ActionSheet,
            main_thread(),
        );
        let me = self.retain();
        let add = |title: &str, style: UIAlertActionStyle, act: fn(&Viewer)| {
            let weak = Weak::from_retained(&me);
            let handler = RcBlock::new(move |_: NonNull<UIAlertAction>| {
                if let Some(viewer) = weak.load() {
                    act(&viewer);
                }
            });
            let action = UIAlertAction::actionWithTitle_style_handler(
                Some(&NSString::from_str(title)),
                style,
                Some(&*handler),
                main_thread(),
            );
            sheet.addAction(&action);
            action
        };
        let undo = add("Undo", UIAlertActionStyle::Default, |viewer| {
            let overlay = &viewer.ivars().overlay;
            overlay.with_ink(Ink::undo);
            overlay.setNeedsDisplay();
        });
        undo.setEnabled(s.overlay.with_ink(|ink| !ink.strokes.is_empty()));
        if s.allow_attach {
            add("Attach to Message", UIAlertActionStyle::Default, |viewer| {
                if let Some(data) = viewer.export().png_representation() {
                    viewer.finish(Some(attachment(data.to_vec())));
                }
            });
        }
        add("Cancel", UIAlertActionStyle::Cancel, |_| {});
        if let Some(popover) = sheet.popoverPresentationController() {
            popover.setSourceView(Some(&s.more));
            popover.setSourceRect(s.more.bounds());
        }
        self.presentViewController_animated_completion(&sheet, true, None);
    }

    /// The shown image with its marks drawn in.
    fn export(&self) -> Retained<UIImage> {
        let s = self.ivars();
        let source = s.sources[self.shown()].clone();
        if s.overlay.with_ink(|ink| ink.strokes.is_empty()) {
            return source;
        }
        let size = unsafe { source.size() };
        let format = UIGraphicsImageRendererFormat::new();
        format.setScale(1.);
        let renderer = UIGraphicsImageRenderer::initWithSize_format(
            UIGraphicsImageRenderer::alloc(),
            size,
            &format,
        );
        let overlay = s.overlay.clone();
        let actions = RcBlock::new(move |_: NonNull<UIGraphicsImageRendererContext>| {
            source.drawInRect(rect(0., 0., size.width, size.height));
            overlay.paint(size);
        });
        // SAFETY: renderer runs the block synchronously in its graphics context.
        unsafe { renderer.imageWithActions(RcBlock::as_ptr(&actions)) }
    }
}

pub(super) fn present(
    images: Vec<ViewerImage>,
    start: usize,
    allow_attach: bool,
    window: &Window,
    cx: &mut App,
) -> Option<Task<Option<PickedPhoto>>> {
    let mtm = main_thread();
    let presenter = presenting_controller(window)?;
    let (sources, names): (Vec<_>, Vec<_>) = images
        .into_iter()
        .filter_map(|image| {
            let source = UIImage::imageWithData(&NSData::with_bytes(&image.bytes))?;
            let size = unsafe { source.size() };
            (size.width > 0. && size.height > 0.).then(|| (source, image.name.unwrap_or_default()))
        })
        .unzip();
    if sources.is_empty() {
        return None;
    }
    let start = start.min(sources.len() - 1);
    let (sender, receiver) = oneshot::channel();
    let overlay = Overlay::alloc(mtm).set_ivars(Marks {
        inks: RefCell::new(sources.iter().map(|_| Ink::default()).collect()),
        shown: Cell::new(start),
    });
    let overlay: Retained<Overlay> =
        unsafe { msg_send![super(overlay), initWithFrame: CGRect::default()] };
    overlay.setOpaque(false);
    let thumb_buttons: Vec<Retained<UIButton>> = if sources.len() > 1 {
        sources
            .iter()
            .enumerate()
            .map(|(n, source)| {
                let thumb = UIButton::buttonWithType(UIButtonType::Custom, mtm);
                thumb.setImage_forState(Some(source), UIControlState::Normal);
                thumb.setTag(n as isize);
                thumb.setClipsToBounds(true);
                if let Some(view) = thumb.imageView() {
                    view.setContentMode(UIViewContentMode::ScaleAspectFill);
                }
                unsafe {
                    // Fill the button: UIControlContentHorizontal/VerticalAlignmentFill.
                    let _: () = msg_send![&thumb, setContentHorizontalAlignment: 3isize];
                    let _: () = msg_send![&thumb, setContentVerticalAlignment: 3isize];
                    let white: *const CGColor = msg_send![&UIColor::whiteColor(), CGColor];
                    let layer = layer(&thumb);
                    let _: () = msg_send![&layer, setCornerRadius: 6. as CGFloat];
                    let _: () = msg_send![&layer, setBorderColor: white];
                }
                thumb
            })
            .collect()
    } else {
        Vec::new()
    };
    let viewer = Viewer::alloc(mtm).set_ivars(State {
        image: UIImageView::initWithImage(UIImageView::alloc(mtm), Some(&sources[start])),
        sources,
        names,
        overlay,
        scroll: UIScrollView::new(mtm),
        pen: unsafe {
            UIPanGestureRecognizer::initWithTarget_action(
                UIPanGestureRecognizer::alloc(mtm),
                None,
                None,
            )
        },
        close: glyph_button("xmark", 17.),
        more: glyph_button("ellipsis", 17.),
        title: label(14.5, true, 1.),
        subtitle: label(12., false, 0.6),
        thumbs: UIScrollView::new(mtm),
        thumb_buttons,
        capsule: UIView::new(mtm),
        draw: glyph_button("pencil.line", 17.),
        save: glyph_button("square.and.arrow.down", 17.),
        share: glyph_button("square.and.arrow.up", 17.),
        allow_attach,
        fitted: Cell::new(CGRect::default()),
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
    s.thumbs.setShowsHorizontalScrollIndicator(false);
    for thumb in &s.thumb_buttons {
        s.thumbs.addSubview(thumb);
    }
    view.addSubview(&s.thumbs);
    for control in [&s.close, &s.more] {
        dark_glass(control, CONTROL / 2.);
        view.addSubview(control);
    }
    view.addSubview(&s.title);
    view.addSubview(&s.subtitle);
    dark_glass(&s.capsule, CONTROL / 2.);
    for control in [&s.draw, &s.save, &s.share] {
        let _: () = unsafe { msg_send![&layer(control), setCornerRadius: (GLYPH / 2.) as CGFloat] };
        s.capsule.addSubview(control);
    }
    view.addSubview(&s.capsule);
    // SAFETY: selectors below match the methods declared on Viewer.
    unsafe {
        s.scroll
            .setDelegate(Some(ProtocolObject::from_ref(&*viewer)));
        s.pen.addTarget_action(&viewer, sel!(mark:));
        for (direction, action) in [(2usize, sel!(showNext)), (1usize, sel!(showPrevious))] {
            let swipe = UISwipeGestureRecognizer::initWithTarget_action(
                UISwipeGestureRecognizer::alloc(mtm),
                None,
                None,
            );
            swipe.addTarget_action(&viewer, action);
            // UISwipeGestureRecognizerDirectionLeft (2) shows the next image.
            let _: () = msg_send![&swipe, setDirection: direction];
            s.scroll.addGestureRecognizer(&swipe);
        }
    }
    let controls = [
        (&s.close, sel!(closeImage)),
        (&s.more, sel!(showMore)),
        (&s.draw, sel!(togglePen)),
        (&s.save, sel!(saveImage)),
        (&s.share, sel!(shareImage)),
    ];
    for (control, action) in controls {
        unsafe {
            control.addTarget_action_forControlEvents(
                Some(&viewer),
                action,
                UIControlEvents::TouchUpInside,
            );
        }
    }
    for thumb in &s.thumb_buttons {
        unsafe {
            thumb.addTarget_action_forControlEvents(
                Some(&viewer),
                sel!(pickThumb:),
                UIControlEvents::TouchUpInside,
            );
        }
    }
    viewer.show(start);
    presenter.presentViewController_animated_completion(&viewer, true, None);
    Some(cx.spawn(async move |_| receiver.await.ok().flatten()))
}
