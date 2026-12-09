//! The GPUI side of a host surface.
//!
//! A surface is created, framed, commanded and destroyed through
//! [`ui_core::host::Surfaces`]; that contract carries no GPUI types. A
//! [`SurfaceMount`] is the second half: it puts a surface the host holds into
//! the element tree and moves keyboard focus into it. The element stays
//! platform-owned, so no window pointer or native handle reaches the caller.

use gpui::{AnyElement, App, Bounds, Pixels, Window};
use ui_core::host::{Handle, HostError};

/// Mounts host surfaces into the GPUI element tree.
///
/// The workspace receives one `Rc<dyn SurfaceMount>` next to its host; the
/// host does not inherit it. The element reports its final, clipped,
/// window-relative bounds to the host through `Surfaces::surface_frame` while
/// it is prepainted, and an element that is not painted leaves its surface
/// hidden and unable to take input.
///
/// A mount never claims a surface it cannot show. [`focus`](Self::focus)
/// never returns `Ok` for one: a platform without a surface backend gets
/// [`HostError::Unsupported`], a handle the mount never issued or a
/// destroyed surface gets [`HostError::StaleHandle`], and a surface that is
/// not mounted gets [`HostError::InvalidInput`]. The element of such a
/// surface shows nothing, so the owner's fallback panel stays the visible
/// outcome.
pub trait SurfaceMount {
    /// The element that shows surface `id` at its laid-out bounds.
    fn element(&self, id: Handle) -> AnyElement;

    /// Gives keyboard input to surface `id`.
    fn focus(&self, id: Handle, window: &mut Window, cx: &mut App) -> Result<(), HostError>;

    /// The parts of surface `id` that the last frame drawn in `window` left
    /// visible, in logical px relative to the window: where its element was
    /// painted, less what was painted over it, as disjoint rectangles in
    /// reading order. Empty when that frame did not show the surface.
    ///
    /// `None` from a mount whose platform does not composite surfaces as
    /// native views and so has no such report, which is the default.
    fn visible_region(&self, _id: Handle, _window: &Window) -> Option<Vec<Bounds<Pixels>>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::SurfaceMount;

    /// The workspace holds its mount as a shared trait object.
    #[test]
    fn a_mount_is_usable_as_a_shared_trait_object() {
        let mounts: Vec<Rc<dyn SurfaceMount>> = Vec::new();
        assert!(mounts.is_empty());
    }
}
