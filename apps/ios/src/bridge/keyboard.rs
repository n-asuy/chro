//! Keyboard coverage in host-view points. The platform inset is a destination.
use gpui::{Pixels, Window};
#[cfg(any(target_os = "ios", test))]
use {crate::shell::Motion, std::time::Instant};

pub fn live_ime_bottom(window: &mut Window) -> Pixels {
    sample(window)
}

pub fn effective_bottom(window: &mut Window) -> Pixels {
    live_ime_bottom(window).max(window.insets().safe_area.bottom)
}

pub(crate) fn sample(window: &Window) -> Pixels {
    let target = window.insets().ime.bottom;
    #[cfg(target_os = "ios")]
    if let Some(value) = ios::read(window, target.into()) {
        return gpui::px(value);
    }
    target
}

#[cfg(any(target_os = "ios", test))]
#[derive(Default)]
struct Tracking {
    current: f32,
    target: f32,
    stationary_since: Option<Instant>,
    fallback: Option<Motion>,
}

#[cfg(any(target_os = "ios", test))]
impl Tracking {
    fn update(
        &mut self,
        now: Instant,
        target: f32,
        actual: Option<f32>,
        interactive: bool,
    ) -> (f32, bool) {
        if self.target != target {
            self.target = target;
            self.stationary_since = Some(now);
            self.fallback = None;
        }
        let live = actual.unwrap_or(target);
        let jump = (live - self.current).abs() > 24.;
        let terminal = (live - target).abs() <= 0.5;
        // Several shell views can sample the same presentation frame.
        // Only elapsed time without movement identifies a stalled guide.
        if (live - self.current).abs() > 0.01 {
            self.stationary_since = Some(now);
        }
        let stalled = now
            .duration_since(*self.stationary_since.get_or_insert(now))
            .as_secs_f32()
            > 0.05;
        if interactive && actual.is_some() && !terminal {
            self.fallback = None;
            self.current = live;
            self.stationary_since = Some(now);
        } else if let Some(motion) = self.fallback {
            self.current = motion.value(now);
            if terminal && (self.current - target).abs() <= 0.5 {
                self.current = target;
                self.fallback = None;
            }
        } else if (terminal && jump) || (stalled && !terminal) {
            self.fallback = Some(Motion::keyboard(self.current, target, now));
        } else {
            self.current = live;
        }
        (self.current, (self.current - target).abs() > 0.5)
    }
}

#[cfg(target_os = "ios")]
mod ios {
    use super::*;
    use crate::bridge::native::{host_view, main_thread};
    use objc2::{
        define_class, msg_send, rc::Retained, runtime::ProtocolObject, sel, DefinedClass,
        MainThreadOnly,
    };
    use objc2_foundation::NSObjectProtocol;
    use objc2_ui_kit::{
        UIGestureRecognizer, UIGestureRecognizerDelegate, UIGestureRecognizerState as State,
        UIPanGestureRecognizer as Pan, UIView,
    };
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    struct Data {
        tracking: RefCell<Tracking>,
        dragging: Cell<bool>,
        dismissed: Cell<bool>,
    }

    define_class!(
        // SAFETY: UIKit owns the view and dispatches the pan on the main thread.
        #[unsafe(super(UIView))]
        #[thread_kind=MainThreadOnly]
        #[name="ChroKeyboardProbe"]
        #[ivars=Data]
        struct Probe;
        unsafe impl NSObjectProtocol for Probe {}
        unsafe impl UIGestureRecognizerDelegate for Probe {
            #[unsafe(method(gestureRecognizer:shouldRecognizeSimultaneouslyWithGestureRecognizer:))]
            fn simultaneous(&self,_first:&UIGestureRecognizer,_other:&UIGestureRecognizer)->bool {true}
        }
        impl Probe {
            #[unsafe(method(chroPan:))]
            fn pan(&self,pan:&Pan){
                let data=self.ivars();
                if pan.state()==State::Began {data.dismissed.set(false);}
                let active=matches!(pan.state(),State::Began|State::Changed);
                data.dragging.set(false);
                if (!active && pan.state()!=State::Ended) || data.dismissed.get(){return;}
                let Some(host)=pan.view() else {return};
                let delta=pan.translationInView(Some(&host));
                let height=data.tracking.borrow().current;
                if height<=0.5 || delta.y<=delta.x.abs(){return;}
                let entered=pan.locationInView(Some(&host)).y>=host.bounds().size.height-f64::from(height);
                data.dragging.set(active);
                if entered || (delta.y>56. && pan.velocityInView(Some(&host)).y>450.) {
                    data.dismissed.set(true);
                    data.dragging.set(false);
                    host.endEditing(true);
                }
            }
        }
    );

    fn probe(host: &UIView) -> Retained<Probe> {
        const TAG: isize = 0x4348524b;
        if let Some(view) = host
            .viewWithTag(TAG)
            .and_then(|v| v.downcast::<Probe>().ok())
        {
            return view;
        }
        let mtm = main_thread();
        let this = Probe::alloc(mtm).set_ivars(Data::default());
        // SAFETY: UIView's designated initializer takes a CGRect.
        let frame = objc2_core_foundation::CGRect::default();
        let view: Retained<Probe> = unsafe { msg_send![super(this),initWithFrame:frame] };
        view.setTag(TAG);
        view.setHidden(true);
        view.setUserInteractionEnabled(false);
        view.setTranslatesAutoresizingMaskIntoConstraints(false);
        host.addSubview(&view);
        let guide = host.keyboardLayoutGuide();
        guide.setUsesBottomSafeArea(false);
        view.bottomAnchor()
            .constraintEqualToAnchor(&guide.topAnchor())
            .setActive(true);
        view.leadingAnchor()
            .constraintEqualToAnchor(&host.leadingAnchor())
            .setActive(true);
        view.widthAnchor()
            .constraintEqualToConstant(0.)
            .setActive(true);
        view.heightAnchor()
            .constraintEqualToConstant(0.)
            .setActive(true);
        // SAFETY: chroPan: accepts this recognizer, and the host owns both.
        let pan = unsafe {
            Pan::initWithTarget_action(Pan::alloc(mtm), Some(&view), Some(sel!(chroPan:)))
        };
        pan.setCancelsTouchesInView(false);
        pan.setDelegate(Some(ProtocolObject::from_ref(&*view)));
        host.addGestureRecognizer(&pan);
        view
    }

    pub(super) fn read(window: &Window, target: f32) -> Option<f32> {
        let host = host_view(window)?;
        let probe = probe(&host);
        let height = host.bounds().size.height;
        // SAFETY: read the presentation copy only, without mutating it.
        let actual = unsafe { probe.layer().presentationLayer() }
            .map(|layer| layer.frame().origin.y)
            .filter(|y| *y > 0.)
            .map(|y| (height - y).max(0.) as f32);
        let data = probe.ivars();
        let (value, moving) =
            data.tracking
                .borrow_mut()
                .update(Instant::now(), target, actual, data.dragging.get());
        if moving {
            window.request_animation_frame();
        }
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_samples_follow_the_guide_and_interactive_pull() {
        let mut tracker = Tracking::default();
        let start = Instant::now();
        for (index, live) in [0., 18., 75., 130., 185., 240., 280., 286.]
            .into_iter()
            .enumerate()
        {
            let now = start + std::time::Duration::from_millis(16 * index as u64);
            for _ in 0..3 {
                assert_eq!(tracker.update(now, 286., Some(live), false).0, live);
            }
        }
        let now = start + std::time::Duration::from_millis(400);
        assert_eq!(tracker.update(now, 286., Some(182.), true), (182., true));
    }

    #[test]
    fn instant_destination_is_interpolated_in_both_directions() {
        let mut tracker = Tracking::default();
        let start = Instant::now();
        for (base, target) in [(0, 286.), (1000, 0.)] {
            for frame in 0..100 {
                let last = tracker.current;
                let now = start + std::time::Duration::from_millis(base + frame * 8);
                let (value, _) = tracker.update(now, target, Some(target), false);
                assert!((value - last).abs() < 24.);
                assert!((value - target).abs() <= (last - target).abs());
            }
            assert_eq!(tracker.current, target);
        }
    }
}
