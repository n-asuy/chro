//! The app's chrome that every screen shares: the navigation stack, the root
//! tabs and their bar, the bottom sheet and the toast.
mod motion;
mod navigator;
mod route;
mod sheets;
pub mod tabs;
mod toasts;

pub use motion::Motion;
pub use navigator::{Navigator, ScreenFactory};
pub use route::{FileLocation, FolderPickerContext, PanelRoute, Route};
pub use sheets::Sheets;
pub use tabs::{Tab, TabBadges, TabBar};
pub use toasts::{Toast, ToastAction, Toasts, DEFAULT_DURATION};

use gpui::Entity;

/// What a screen holds to present sheets and toasts. The workspace's
/// navigator is handed to its screens separately, since it exists only
/// while a desktop is connected.
#[derive(Clone)]
pub struct Shell {
    pub sheets: Entity<Sheets>,
    pub toasts: Entity<Toasts>,
}
