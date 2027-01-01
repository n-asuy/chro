//! The native iOS floating edit menu (`Cut`, `Copy`, `Paste`, `Select All`),
//! driven by `UIEditMenuInteraction` on the GPUI window's Metal view.
//!
//! Why `UIEditMenuInteraction` instead of attaching `UITextInteraction` to the
//! whole window:
//! - `UITextInteraction` installs its own tap recognizers on the Metal view,
//!   which can swallow taps meant for GPUI buttons (Send, `+`, Back) while a
//!   field is focused.
//! - The keyboard and standard edit commands target GPUI's separate
//!   `GPUITextInputView`. We add their handlers there before it takes focus.
//!
//! Calling [`present`] from a long press or a tap on an already-focused caret
//! opens the system callout pointing at `spec.target` without adding competing
//! gesture recognizers to the window. Checking [`clipboard_has_text`] uses
//! `UIPasteboard.hasStrings` / `hasURLs` on iOS so opening the menu never
//! triggers the system paste-permission alert before the person taps Paste.
use gpui::{App, Bounds, Pixels, Window};

/// Install the keyboard's edit actions before GPUI reconciles first responder.
pub fn ensure_text_input_responder(window: &Window) {
    #[cfg(target_os = "ios")]
    uikit::ensure_text_input_responder(window);
    #[cfg(not(target_os = "ios"))]
    let _ = window;
}

// All fields in the window share one UIKit responder. Track the GPUI field
// too so a late provider completion cannot paste into a different field.
#[cfg(any(target_os = "ios", test))]
thread_local! {
    static FOCUSED_INPUT: std::cell::Cell<Option<(gpui::EntityId, bool)>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn set_focused_input(id: gpui::EntityId, masked: bool) {
    #[cfg(any(target_os = "ios", test))]
    FOCUSED_INPUT.set(Some((id, masked)));
    #[cfg(not(any(target_os = "ios", test)))]
    let _ = (id, masked);
}

pub(crate) fn clear_focused_input(id: gpui::EntityId) {
    #[cfg(any(target_os = "ios", test))]
    if matches!(FOCUSED_INPUT.get(), Some((current, _)) if current == id) {
        FOCUSED_INPUT.set(None);
    }
    #[cfg(not(any(target_os = "ios", test)))]
    let _ = id;
}

#[cfg(any(target_os = "ios", test))]
pub(crate) fn allows_copy_or_cut() -> bool {
    matches!(FOCUSED_INPUT.get(), Some((_, false)))
}

#[cfg(any(target_os = "ios", test))]
const PASTE_TYPES: [&str; 4] = [
    "public.plain-text",
    "public.utf8-plain-text",
    "public.text",
    "public.url",
];

#[cfg(any(target_os = "ios", test))]
fn paste_type(mut conforms: impl FnMut(&str) -> bool) -> Option<&'static str> {
    PASTE_TYPES.into_iter().find(|ty| conforms(ty))
}

#[cfg(any(target_os = "ios", test))]
fn resolve_paste(text: Option<String>, url: impl FnOnce() -> Option<String>) -> Option<String> {
    text.filter(|s| !s.is_empty())
        .or_else(url)
        .filter(|s| !s.is_empty())
}

/// A bare newline in insertText: means the Return key to TextInput.
#[cfg(any(target_os = "ios", test))]
pub(crate) fn paste_for_insertion(text: &str) -> &str {
    match text {
        "\n" | "\r\n" => " ",
        _ => text,
    }
}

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
    #[cfg(target_os = "ios")]
    {
        let _ = cx;
        uikit::pasteboard_text()
    }
    #[cfg(not(target_os = "ios"))]
    {
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .filter(|s| !s.is_empty())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_prefers_nonempty_text_then_url() {
        let url = "https://x.com/example/status/42";
        assert_eq!(
            resolve_paste(Some("copied".into()), || panic!("unexpected URL read")).as_deref(),
            Some("copied")
        );
        for empty in [None, Some(String::new())] {
            assert_eq!(
                resolve_paste(empty, || Some(url.into())).as_deref(),
                Some(url)
            );
        }
        assert_eq!(resolve_paste(None, || None), None);
        assert_eq!(
            resolve_paste(Some(String::new()), || Some(String::new())),
            None
        );
    }

    #[test]
    fn only_return_key_sequences_are_normalized() {
        assert_eq!(paste_for_insertion("\n"), " ");
        assert_eq!(paste_for_insertion("\r\n"), " ");
        for text in ["\r", "\n\n", "a\r\nb\n", "https://x.com/"] {
            assert_eq!(paste_for_insertion(text), text);
        }
    }

    #[test]
    fn providers_accept_text_and_urls() {
        for ty in [
            "public.plain-text",
            "public.utf8-plain-text",
            "public.text",
            "public.url",
        ] {
            assert_eq!(paste_type(|candidate| candidate == ty), Some(ty));
        }
        assert_eq!(paste_type(|ty| ty == "public.png"), None);
        assert_eq!(
            paste_type(|ty| matches!(ty, "public.url" | "public.text")),
            Some("public.text")
        );
    }
}

#[cfg(target_os = "ios")]
mod uikit {
    use super::{
        allows_copy_or_cut, paste_for_insertion, paste_type, resolve_paste, EditAction,
        EditMenuSpec, FOCUSED_INPUT, PASTE_TYPES,
    };
    use crate::bridge::native::{host_view, main_thread, rect};
    use block2::RcBlock;
    use dispatch2::{DispatchQueue, MainThreadBound};
    use futures::channel::oneshot;
    use gpui::Window;
    use objc2::rc::{Retained, Weak};
    use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, ProtocolObject, Sel};
    use objc2::{
        define_class, extern_class, extern_conformance, msg_send, sel, ClassType, DefinedClass,
        MainThreadMarker, MainThreadOnly,
    };
    use objc2_core_foundation::{CGPoint, CGRect};
    use objc2_foundation::{
        NSArray, NSBundle, NSError, NSItemProvider, NSObject, NSObjectProtocol, NSProgress,
        NSString, NSURL,
    };
    use objc2_ui_kit::{
        UIAction, UIEditMenuConfiguration, UIEditMenuInteraction, UIEditMenuInteractionDelegate,
        UIKeyInput, UIMenu, UIMenuElement, UIPasteConfiguration, UIPasteConfigurationSupporting,
        UIPasteboard, UIResponder, UITextInput, UITextInputTraits, UITextRange, UIView,
    };
    use std::cell::{Cell, RefCell};
    use std::ptr::NonNull;
    use std::rc::Rc;
    use std::sync::{Arc, Once};

    pub(super) fn pasteboard_has_text() -> bool {
        let pasteboard = UIPasteboard::generalPasteboard();
        // SAFETY: Called on the main thread; metadata queries do not read contents.
        unsafe { pasteboard.hasStrings() || pasteboard.hasURLs() }
    }

    pub(super) fn pasteboard_text() -> Option<String> {
        let pasteboard = UIPasteboard::generalPasteboard();
        // SAFETY: Called on the main thread after the user tapped Paste.
        unsafe {
            resolve_paste(pasteboard.string().map(|s| s.to_string()), || {
                pasteboard.URL()?.absoluteString().map(|s| s.to_string())
            })
        }
    }

    // SAFETY: gpui_ios registers this UIView subclass and implements these
    // protocols. Only its instances receive the methods installed below.
    extern_class!(
        #[unsafe(super(UIView, UIResponder, NSObject))]
        #[thread_kind = MainThreadOnly]
        struct GPUITextInputView;
    );
    extern_conformance!(
        unsafe impl NSObjectProtocol for GPUITextInputView {}
    );
    extern_conformance!(
        unsafe impl UITextInputTraits for GPUITextInputView {}
    );
    extern_conformance!(
        unsafe impl UIKeyInput for GPUITextInputView {}
    );
    extern_conformance!(
        unsafe impl UITextInput for GPUITextInputView {}
    );

    pub(super) fn ensure_text_input_responder(window: &Window) {
        static INSTALLED: Once = Once::new();
        let mtm = main_thread();
        let Some(class) = AnyClass::get(c"GPUITextInputView") else {
            return;
        };
        INSTALLED.call_once(|| install_actions(class));
        let Some(host) = host_view(window) else {
            return;
        };
        for view in host.subviews().iter() {
            if view.isKindOfClass(class) && view.pasteConfiguration().is_none() {
                let types = NSArray::from_retained_slice(&PASTE_TYPES.map(NSString::from_str));
                let configuration = UIPasteConfiguration::initWithAcceptableTypeIdentifiers(
                    UIPasteConfiguration::alloc(mtm),
                    &types,
                );
                view.setPasteConfiguration(Some(&configuration));
            }
        }
    }

    type Input = GPUITextInputView;
    type Providers = NSArray<NSItemProvider>;

    fn install_actions(class: &AnyClass) {
        use objc2::ffi::class_addMethod;
        use std::mem::transmute;
        type Validate = extern "C-unwind" fn(&Input, Sel, Sel, Option<&AnyObject>) -> Bool;
        type Action = extern "C-unwind" fn(&Input, Sel, Option<&AnyObject>);
        type CanPaste = extern "C-unwind" fn(&Input, Sel, &Providers) -> Bool;
        type Paste = extern "C-unwind" fn(&Input, Sel, &Providers);

        let class = std::ptr::from_ref(class).cast_mut();
        // SAFETY: These encodings match the typed IMPs on arm64 iOS.
        // class_addMethod leaves any implementation in GPUI itself intact.
        unsafe {
            class_addMethod(
                class,
                sel!(canPerformAction:withSender:),
                transmute::<Validate, Imp>(can_perform),
                c"B@::@".as_ptr(),
            );
            for action in [
                sel!(paste:),
                sel!(pasteAndMatchStyle:),
                sel!(copy:),
                sel!(cut:),
                sel!(selectAll:),
            ] {
                class_addMethod(
                    class,
                    action,
                    transmute::<Action, Imp>(perform),
                    c"v@:@".as_ptr(),
                );
            }
            class_addMethod(
                class,
                sel!(canPasteItemProviders:),
                transmute::<CanPaste, Imp>(can_paste_providers),
                c"B@:@".as_ptr(),
            );
            class_addMethod(
                class,
                sel!(pasteItemProviders:),
                transmute::<Paste, Imp>(paste_providers),
                c"v@:@".as_ptr(),
            );
        }
    }

    fn exportable_range(this: &Input) -> Option<Retained<UITextRange>> {
        if !allows_copy_or_cut() {
            return None;
        }
        this.selectedTextRange().filter(|range| !range.isEmpty())
    }

    extern "C-unwind" fn can_perform(
        this: &Input,
        _: Sel,
        action: Sel,
        sender: Option<&AnyObject>,
    ) -> Bool {
        if this.isFirstResponder() {
            if action == sel!(paste:) || action == sel!(pasteAndMatchStyle:) {
                return Bool::new(pasteboard_has_text());
            }
            if action == sel!(copy:) || action == sel!(cut:) {
                return Bool::new(exportable_range(this).is_some());
            }
            if action == sel!(selectAll:) {
                return Bool::new(this.hasText());
            }
        }
        // SAFETY: Forward the original arguments to UIView's implementation.
        unsafe { msg_send![super(this), canPerformAction: action, withSender: sender] }
    }

    fn insert_paste(this: &Input, text: &str) {
        this.insertText(&NSString::from_str(paste_for_insertion(text)));
    }

    extern "C-unwind" fn perform(this: &Input, action: Sel, _: Option<&AnyObject>) {
        if !this.isFirstResponder() {
            return;
        }
        if action == sel!(paste:) || action == sel!(pasteAndMatchStyle:) {
            if let Some(text) = pasteboard_text() {
                insert_paste(this, &text);
            }
        } else if action == sel!(selectAll:) {
            if let Some(range) = this.textRangeFromPosition_toPosition(
                &this.beginningOfDocument(),
                &this.endOfDocument(),
            ) {
                this.setSelectedTextRange(Some(&range));
            }
        } else if action == sel!(copy:) || action == sel!(cut:) {
            let Some(range) = exportable_range(this) else {
                return;
            };
            let Some(text) = this.textInRange(&range).filter(|s| !s.is_empty()) else {
                return;
            };
            // SAFETY: The selected string is live and UIKit runs on the main thread.
            unsafe { UIPasteboard::generalPasteboard().setString(Some(&text)) };
            if action == sel!(cut:) {
                this.replaceRange_withText(&range, &NSString::from_str(""));
            }
        }
    }

    fn supported_provider(
        providers: &Providers,
    ) -> Option<(Retained<NSItemProvider>, &'static str)> {
        providers.iter().find_map(|provider| {
            let ty = paste_type(|ty| {
                provider.hasItemConformingToTypeIdentifier(&NSString::from_str(ty))
            })?;
            Some((provider, ty))
        })
    }

    extern "C-unwind" fn can_paste_providers(_: &Input, _: Sel, providers: &Providers) -> Bool {
        Bool::new(supported_provider(providers).is_some())
    }

    fn provider_text(item: &AnyObject) -> Option<String> {
        if let Some(url) = item.downcast_ref::<NSURL>() {
            return url.absoluteString().map(|s| s.to_string());
        }
        item.downcast_ref::<NSString>().map(|s| s.to_string())
    }

    extern "C-unwind" fn paste_providers(this: &Input, _: Sel, providers: &Providers) {
        if !this.isFirstResponder() {
            return;
        }
        let Some((provider, ty)) = supported_provider(providers) else {
            return;
        };
        // SAFETY: This is an explicit paste. Never substitute unrelated clipboard
        // contents when a control supplies its own providers.
        let current = unsafe { UIPasteboard::generalPasteboard().itemProviders() };
        if current.isEqualToArray(providers) {
            if let Some(text) = pasteboard_text() {
                insert_paste(this, &text);
                return;
            }
        }

        let focused = FOCUSED_INPUT.get();
        let target = Arc::new(MainThreadBound::new(Weak::<UIView>::new(this), this.mtm()));
        let completion = RcBlock::new(move |item: *mut AnyObject, _: *mut NSError| {
            // SAFETY: Foundation lends the optional item for the callback.
            let Some(item) = (unsafe { item.as_ref() }) else {
                return;
            };
            let Some(text) = provider_text(item).filter(|s| !s.is_empty()) else {
                return;
            };
            let target = target.clone();
            DispatchQueue::main().exec_async(move || {
                let Some(view) = target.get(main_thread()).load() else {
                    return;
                };
                if view.isFirstResponder() && FOCUSED_INPUT.get() == focused {
                    if let Ok(input) = view.downcast::<Input>() {
                        insert_paste(&input, &text);
                    }
                }
            });
        });
        // Untyped loadItem can return the URL of a temporary pasteboard file.
        // Ask Foundation to decode the value, including binary URL plists.
        let class = if ty == "public.url" {
            NSURL::class()
        } else {
            NSString::class()
        };
        // SAFETY: Both classes implement NSItemProviderReading. Foundation
        // copies the (object, error) block and returns an NSProgress. Only
        // the main queue accesses the weak view.
        let _progress: Retained<NSProgress> = unsafe {
            msg_send![&*provider, loadObjectOfClass: class, completionHandler: &*completion]
        };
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
