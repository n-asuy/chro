//! The operating system's motion preference, read by `motion.rs` and
//! reported through `Clock::environment`.

/// Whether the user asked the system to reduce motion.
#[cfg(target_os = "macos")]
pub(crate) fn system_prefers_reduced_motion() -> bool {
    use objc2::runtime::{AnyClass, AnyObject, Bool};

    let Some(workspace_class) = AnyClass::get(c"NSWorkspace") else {
        return false;
    };
    let workspace: *mut AnyObject = unsafe { objc2::msg_send![workspace_class, sharedWorkspace] };
    if workspace.is_null() {
        return false;
    }
    let reduce: Bool =
        unsafe { objc2::msg_send![workspace, accessibilityDisplayShouldReduceMotion] };
    reduce.as_bool()
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn system_prefers_reduced_motion() -> bool {
    false
}
