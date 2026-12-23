//! The native iOS floating edit menu (`Cut`, `Copy`, `Paste`, `Select All`),
//! driven by `UIEditMenuInteraction` on the GPUI window's Metal view.
//!
//! Why `UIEditMenuInteraction` instead of attaching `UITextInteraction` to the
//! whole window:
//! - `UITextInteraction` installs its own tap recognizers on the Metal view,
//!   which can swallow taps meant for GPUI buttons (Send, `+`, Back) while a
//!   field is focused.
//! - `GPUITextInputView` only implements `UITextInput`, not `UIResponder`'s
//!   `cut:` / `copy:` / `paste:` / `selectAll:`.
//!
//! Calling [`present`] from a long press or a tap on an already-focused caret
//! opens the system callout pointing at `spec.target` without adding competing
//! gesture recognizers to the window. Checking [`clipboard_has_text`] uses
//! `UIPasteboard.hasStrings` / `hasURLs` on iOS so opening the menu never
//! triggers the system paste-permission alert before the person taps Paste.
use gpui::{App, Bounds, Pixels, Window};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditAction {
    Cut,
    Copy,
    Paste,
    SelectAll,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EditMenuSpec {
    /// Target caret or selection rectangle in window points.
    pub target: Bounds<Pixels>,
    pub can_cut: bool,
    pub can_copy: bool,
    pub can_paste: bool,
    pub can_select_all: bool,
}

impl EditMenuSpec {
    pub fn has_any_action(&self) -> bool {
        self.can_cut || self.can_copy || self.can_paste || self.can_select_all
    }
}

/// Whether the system pasteboard currently carries text or a URL, checked
/// without reading its contents on iOS (which would prompt for permission).
pub fn clipboard_has_text(cx: &App) -> bool {
    #[cfg(target_os = "ios")]
    {
        let _ = cx;
        uikit::pasteboard_has_text()
    }
    #[cfg(not(target_os = "ios"))]
    {
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .is_some_and(|text| !text.is_empty())
    }
}

/// Reads text from the clipboard when the person actually chooses Paste.
pub fn read_clipboard_text(cx: &App) -> Option<String> {
    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
        if !text.is_empty() {
            return Some(text);
        }
    }
    #[cfg(target_os = "ios")]
    {
        uikit::pasteboard_url_string()
    }
    #[cfg(not(target_os = "ios"))]
    {
        None
    }
}

/// Presents the system edit menu above or below `spec.target`, invoking
/// `on_action` on the main thread when an item is chosen.
pub fn present(
    spec: EditMenuSpec,
    window: &mut Window,
    cx: &mut App,
    on_action: impl FnOnce(EditAction, &mut Window, &mut App) + 'static,
) {
    if !spec.has_any_action() {
        dismiss(window);
        return;
    }
    let (tx, rx) = futures::channel::oneshot::channel::<EditAction>();
    window
        .spawn(cx, async move |cx| {
            if let Ok(action) = rx.await {
                cx.update(|window, cx| on_action(action, window, cx)).ok();
            }
        })
        .detach();

    #[cfg(target_os = "ios")]
    uikit::present(spec, window, tx);

    #[cfg(not(target_os = "ios"))]
    {
        let _ = window;
        non_ios::record_present(spec, tx);
    }
}

/// Hides the active edit menu, if one is visible.
pub fn dismiss(window: &Window) {
    #[cfg(target_os = "ios")]
    uikit::dismiss(window);

    #[cfg(not(target_os = "ios"))]
    {
        let _ = window;
        non_ios::record_dismiss();
    }
}

#[cfg(not(target_os = "ios"))]
// Android's thread_local! expansion triggers this lint even for the const block below.
#[cfg_attr(target_os = "android", expect(clippy::missing_const_for_thread_local))]
mod non_ios {
    use super::{EditAction, EditMenuSpec};
    use futures::channel::oneshot;
    use std::cell::RefCell;

    thread_local! {
        static ACTIVE: RefCell<Option<(EditMenuSpec, oneshot::Sender<EditAction>)>> =
            const { RefCell::new(None) };
    }

    pub(super) fn record_present(spec: EditMenuSpec, tx: oneshot::Sender<EditAction>) {
        ACTIVE.with_borrow_mut(|slot| *slot = Some((spec, tx)));
    }

    pub(super) fn record_dismiss() {
        ACTIVE.with_borrow_mut(|slot| *slot = None);
    }

    #[cfg(test)]
    pub(super) fn active_spec() -> Option<EditMenuSpec> {
        ACTIVE.with_borrow(|slot| slot.as_ref().map(|(spec, _)| *spec))
    }

    #[cfg(test)]
    pub(super) fn trigger(action: EditAction) -> bool {
        let sender = ACTIVE.with_borrow_mut(|slot| slot.take().map(|(_, tx)| tx));
        sender.is_some_and(|tx| tx.send(action).is_ok())
    }
}

#[cfg(all(test, not(target_os = "ios")))]
pub(crate) fn active_spec_for_tests() -> Option<EditMenuSpec> {
    non_ios::active_spec()
}

#[cfg(all(test, not(target_os = "ios")))]
pub(crate) fn trigger_for_tests(action: EditAction) -> bool {
    non_ios::trigger(action)
}

#[cfg(target_os = "ios")]
mod uikit {
    use super::{EditAction, EditMenuSpec};
    use crate::bridge::native::{host_view, main_thread, rect};
    use block2::RcBlock;
    use futures::channel::oneshot;
    use gpui::Window;
    use objc2::rc::{Retained, Weak};
    use objc2::runtime::ProtocolObject;
    use objc2::{
        define_class, msg_send, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly,
    };
    use objc2_core_foundation::{CGPoint, CGRect};
    use objc2_foundation::{NSArray, NSBundle, NSObject, NSObjectProtocol, NSString};
    use objc2_ui_kit::{
        UIAction, UIEditMenuConfiguration, UIEditMenuInteraction, UIEditMenuInteractionDelegate,
        UIMenu, UIMenuElement, UIPasteboard, UIView,
    };
    use std::cell::{Cell, RefCell};
    use std::ptr::NonNull;
    use std::rc::Rc;

    pub(super) fn pasteboard_has_text() -> bool {
        let pasteboard = UIPasteboard::generalPasteboard();
        // SAFETY: Called on the main thread; metadata queries do not read contents.
        unsafe { pasteboard.hasStrings() || pasteboard.hasURLs() }
    }

    pub(super) fn pasteboard_url_string() -> Option<String> {
        let pasteboard = UIPasteboard::generalPasteboard();
        // SAFETY: Called on the main thread after the user tapped Paste.
        let url = unsafe { pasteboard.URL() }?;
        url.absoluteString().map(|s| s.to_string())
    }

    struct MenuSession {
        spec: EditMenuSpec,
        sender: Rc<RefCell<Option<oneshot::Sender<EditAction>>>>,
    }

    struct DelegateIvars {
        target: Cell<CGRect>,
        session: RefCell<Option<MenuSession>>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "ChroEditMenuDelegate"]
        #[ivars = DelegateIvars]
        struct EditMenuDelegate;

        unsafe impl NSObjectProtocol for EditMenuDelegate {}

        unsafe impl UIEditMenuInteractionDelegate for EditMenuDelegate {
            #[unsafe(method_id(editMenuInteraction:menuForConfiguration:suggestedActions:))]
            fn menu_for_configuration(
                &self,
                _interaction: &UIEditMenuInteraction,
                _configuration: &UIEditMenuConfiguration,
                _suggested_actions: &NSArray<UIMenuElement>,
            ) -> Option<Retained<UIMenu>> {
                self.build_menu()
            }

            #[unsafe(method(editMenuInteraction:targetRectForConfiguration:))]
            fn target_rect(
                &self,
                _interaction: &UIEditMenuInteraction,
                _configuration: &UIEditMenuConfiguration,
            ) -> CGRect {
                self.ivars().target.get()
            }
        }
    );

    impl EditMenuDelegate {
        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(DelegateIvars {
                target: Cell::new(CGRect::ZERO),
                session: RefCell::new(None),
            });
            unsafe { msg_send![super(this), init] }
        }

        fn build_menu(&self) -> Option<Retained<UIMenu>> {
            let mtm = self.mtm();
            let (spec, sender) = {
                let borrow = self.ivars().session.borrow();
                let session = borrow.as_ref()?;
                (session.spec, session.sender.clone())
            };
            let mut items: Vec<Retained<UIMenuElement>> = Vec::new();
            for (enabled, key, fallback, action) in [
                (spec.can_cut, "Cut", "Cut", EditAction::Cut),
                (spec.can_copy, "Copy", "Copy", EditAction::Copy),
                (spec.can_paste, "Paste", "Paste", EditAction::Paste),
                (
                    spec.can_select_all,
                    "Select All",
                    "Select All",
                    EditAction::SelectAll,
                ),
            ] {
                if !enabled {
                    continue;
                }
                let title = uikit_localized(key, fallback);
                let sender = sender.clone();
                let block = RcBlock::new(move |_: NonNull<UIAction>| {
                    if let Some(tx) = sender.borrow_mut().take() {
                        let _ = tx.send(action);
                    }
                });
                // SAFETY: `RcBlock` outlives the call because UIKit copies the block.
                let ui_action = unsafe {
                    UIAction::actionWithTitle_image_identifier_handler(
                        &title,
                        None,
                        None,
                        RcBlock::as_ptr(&block),
                        mtm,
                    )
                };
                items.push(ui_action.into_super());
            }
            let array = NSArray::from_retained_slice(&items);
            Some(UIMenu::menuWithChildren(&array, mtm))
        }
    }

    fn uikit_localized(key: &str, fallback: &str) -> Retained<NSString> {
        let key_ns = NSString::from_str(key);
        let fallback_ns = NSString::from_str(fallback);
        // SAFETY: `UIView::class()` is a valid Objective-C class in UIKit.framework.
        let bundle = unsafe { NSBundle::bundleForClass(UIView::class()) };
        bundle.localizedStringForKey_value_table(&key_ns, Some(&fallback_ns), None)
    }

    struct Controller {
        delegate: Retained<EditMenuDelegate>,
        interaction: Retained<UIEditMenuInteraction>,
        attached_to: Option<Weak<UIView>>,
    }

    thread_local! {
        static CONTROLLER: RefCell<Option<Controller>> = const { RefCell::new(None) };
    }

    fn ensure_attached(view: &Retained<UIView>, mtm: MainThreadMarker) {
        CONTROLLER.with_borrow_mut(|slot| {
            let controller = slot.get_or_insert_with(|| {
                let delegate = EditMenuDelegate::new(mtm);
                let interaction = UIEditMenuInteraction::initWithDelegate(
                    UIEditMenuInteraction::alloc(mtm),
                    Some(ProtocolObject::from_ref(&*delegate)),
                );
                Controller {
                    delegate,
                    interaction,
                    attached_to: None,
                }
            });
            let already_attached = controller
                .attached_to
                .as_ref()
                .and_then(Weak::load)
                .is_some_and(|current| Retained::as_ptr(&current) == Retained::as_ptr(view));
            if !already_attached {
                if let Some(previous) = controller.attached_to.take().and_then(|w| w.load()) {
                    previous.removeInteraction(ProtocolObject::from_ref(&*controller.interaction));
                }
                view.addInteraction(ProtocolObject::from_ref(&*controller.interaction));
                controller.attached_to = Some(Weak::from_retained(view));
            }
        });
    }

    pub(super) fn present(
        spec: EditMenuSpec,
        window: &Window,
        sender: oneshot::Sender<EditAction>,
    ) {
        let Some(view) = host_view(window) else {
            return;
        };
        let mtm = main_thread();
        ensure_attached(&view, mtm);
        let mut target = rect(spec.target);
        target.size.width = target.size.width.max(2.0);
        target.size.height = target.size.height.max(18.0);
        let source = CGPoint::new(
            target.origin.x + target.size.width * 0.5,
            target.origin.y + target.size.height * 0.5,
        );
        CONTROLLER.with_borrow(|slot| {
            let Some(controller) = slot.as_ref() else {
                return;
            };
            controller.delegate.ivars().target.set(target);
            *controller.delegate.ivars().session.borrow_mut() = Some(MenuSession {
                spec,
                sender: Rc::new(RefCell::new(Some(sender))),
            });
            // SAFETY: `identifier` is `None` and `source` is a valid view point.
            let config = unsafe {
                UIEditMenuConfiguration::configurationWithIdentifier_sourcePoint(None, source, mtm)
            };
            controller
                .interaction
                .presentEditMenuWithConfiguration(&config);
        });
    }

    pub(super) fn dismiss(window: &Window) {
        let _ = window;
        CONTROLLER.with_borrow(|slot| {
            if let Some(controller) = slot.as_ref() {
                *controller.delegate.ivars().session.borrow_mut() = None;
                controller.interaction.dismissMenu();
            }
        });
    }
}
