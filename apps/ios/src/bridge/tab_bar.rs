//! The system tab bar (`UITabBar`) placed in GPUI's layout.
//!
//! The bar is the system's own view, so it takes the material of the iOS
//! version it runs on. The caller says which item is selected and what the
//! badges read; taps arrive as item indices on the receiver.
use super::native::NativeSlot;
use futures::channel::mpsc::{self, UnboundedReceiver};
use gpui::{IntoElement, Rgba, Window};
use std::cell::RefCell;

/// One item of the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BarItem {
    pub title: &'static str,
    /// The system symbol's name.
    pub symbol: &'static str,
}

/// What the bar shows besides its items.
#[derive(Clone, Debug, PartialEq)]
pub struct BarState {
    pub selected: usize,
    /// Each item's badge, in the items' order.
    pub badges: Vec<Option<String>>,
    pub dark: bool,
    /// The selected item's colour.
    pub tint: Rgba,
}

pub struct SystemTabBar {
    slot: NativeSlot,
    /// What the bar was last told, so only changes reach UIKit.
    state: RefCell<Option<BarState>>,
    #[cfg(target_os = "ios")]
    bar: Option<uikit::Bar>,
}

impl SystemTabBar {
    /// Whether this platform has the bar; without it the element shows nothing.
    pub const AVAILABLE: bool = cfg!(target_os = "ios");

    /// The bar with `items`; the index of each tapped item arrives on the receiver.
    pub fn new(items: &[BarItem], window: &Window) -> (Self, UnboundedReceiver<usize>) {
        let (taps, tapped) = mpsc::unbounded();
        #[cfg(target_os = "ios")]
        {
            let (bar, slot) = match uikit::Bar::open(items, taps, window) {
                Some((bar, slot)) => (Some(bar), slot),
                None => (None, NativeSlot::new(Box::new(super::native::NoView))),
            };
            let bar = Self {
                slot,
                state: RefCell::new(None),
                bar,
            };
            (bar, tapped)
        }
        #[cfg(not(target_os = "ios"))]
        {
            let _ = (items, taps, window);
            let bar = Self {
                slot: NativeSlot::new(Box::new(super::native::NoView)),
                state: RefCell::new(None),
            };
            (bar, tapped)
        }
    }

    /// The bar, filling the bounds it is given.
    pub fn element(&self) -> impl IntoElement {
        self.slot.element()
    }

    /// Shows `state`; a state equal to the last one changes nothing.
    pub fn update(&self, state: BarState) {
        if self.state.borrow().as_ref() == Some(&state) {
            return;
        }
        #[cfg(target_os = "ios")]
        if let Some(bar) = &self.bar {
            bar.show(&state);
        }
        *self.state.borrow_mut() = Some(state);
    }
}

#[cfg(target_os = "ios")]
mod uikit {
    use super::{BarItem, BarState};
    use crate::bridge::native::{host_view, main_thread, ClippedView, NativeSlot};
    use futures::channel::mpsc::UnboundedSender;
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
    use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSString};
    use objc2_ui_kit::{
        UIColor, UIImage, UITabBar, UITabBarDelegate, UITabBarItem, UIUserInterfaceStyle,
    };

    define_class!(
        // SAFETY: NSObject has no subclassing requirements; UIKit calls the
        // delegate on the main thread.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "ChroTabBarDelegate"]
        #[ivars = UnboundedSender<usize>]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl UITabBarDelegate for Delegate {
            #[unsafe(method(tabBar:didSelectItem:))]
            fn did_select(&self, _bar: &UITabBar, item: &UITabBarItem) {
                if let Ok(index) = usize::try_from(item.tag()) {
                    let _ = self.ivars().unbounded_send(index);
                }
            }
        }
    );

    impl Delegate {
        fn new(taps: UnboundedSender<usize>, mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(taps);
            unsafe { msg_send![super(this), init] }
        }
    }

    pub(super) struct Bar {
        bar: Retained<UITabBar>,
        items: Vec<Retained<UITabBarItem>>,
        /// The bar holds its delegate weakly.
        _delegate: Retained<Delegate>,
    }

    impl Bar {
        pub(super) fn open(
            items: &[BarItem],
            taps: UnboundedSender<usize>,
            window: &gpui::Window,
        ) -> Option<(Self, NativeSlot)> {
            let host = host_view(window)?;
            let mtm = main_thread();
            let bar = UITabBar::new(mtm);
            let items: Vec<Retained<UITabBarItem>> = items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    let image = UIImage::systemImageNamed(&NSString::from_str(item.symbol));
                    UITabBarItem::initWithTitle_image_tag(
                        mtm.alloc(),
                        Some(&NSString::from_str(item.title)),
                        image.as_deref(),
                        index as isize,
                    )
                })
                .collect();
            bar.setItems(Some(&NSArray::from_retained_slice(&items)));
            let delegate = Delegate::new(taps, mtm);
            bar.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            let view = Retained::into_super(bar.clone());
            let slot = NativeSlot::new(Box::new(ClippedView::new(host, view, None)));
            let bar = Self {
                bar,
                items,
                _delegate: delegate,
            };
            Some((bar, slot))
        }

        pub(super) fn show(&self, state: &BarState) {
            self.bar
                .setSelectedItem(self.items.get(state.selected).map(|item| &**item));
            for (item, badge) in self.items.iter().zip(&state.badges) {
                let badge = badge.as_deref().map(NSString::from_str);
                item.setBadgeValue(badge.as_deref());
            }
            self.bar.setOverrideUserInterfaceStyle(if state.dark {
                UIUserInterfaceStyle::Dark
            } else {
                UIUserInterfaceStyle::Light
            });
            let tint = UIColor::colorWithRed_green_blue_alpha(
                f64::from(state.tint.r),
                f64::from(state.tint.g),
                f64::from(state.tint.b),
                f64::from(state.tint.a),
            );
            // SAFETY: a tab bar accepts any colour as its tint.
            unsafe { self.bar.setTintColor(Some(&tint)) };
        }
    }
}
