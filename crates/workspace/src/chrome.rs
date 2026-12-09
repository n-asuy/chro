//! Persistent workspace chrome: the two independently resizable docks and the
//! right-dock panel selector. This mirrors the original global dock stores.

use serde::{Deserialize, Serialize};

pub const DEFAULT_DOCK_WIDTH: f32 = 280.0;
pub const MIN_DOCK_WIDTH: f32 = 200.0;
pub const MAX_DOCK_WIDTH: f32 = 600.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LeftDockPanel {
    Projects,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RightDockPanel {
    #[serde(alias = "agent")]
    FileTree,
    Search,
    SourceControl,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LeftDockState {
    pub active_panel: Option<LeftDockPanel>,
    pub width: f32,
    pub collapsed: bool,
}

impl Default for LeftDockState {
    fn default() -> Self {
        Self {
            active_panel: Some(LeftDockPanel::Projects),
            width: DEFAULT_DOCK_WIDTH,
            collapsed: false,
        }
    }
}

impl LeftDockState {
    pub fn set_width(&mut self, width: f32) {
        self.width = clamp_width(width);
    }

    pub fn set_collapsed(&mut self, collapsed: bool) {
        self.collapsed = collapsed;
        self.active_panel = (!collapsed).then_some(LeftDockPanel::Projects);
    }

    pub fn toggle_collapsed(&mut self) {
        self.set_collapsed(!self.collapsed);
    }

    pub fn repair(&mut self) {
        self.set_width(self.width);
        self.set_collapsed(self.collapsed);
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RightDockState {
    pub active_panel: Option<RightDockPanel>,
    pub width: f32,
    pub collapsed: bool,
    /// Increments when Search is explicitly selected so its input can request
    /// focus even when Search was already the active panel.
    #[serde(skip)]
    pub search_focus_generation: u64,
}

impl Default for RightDockState {
    fn default() -> Self {
        Self {
            active_panel: None,
            width: DEFAULT_DOCK_WIDTH,
            collapsed: true,
            search_focus_generation: 0,
        }
    }
}

impl RightDockState {
    pub fn set_width(&mut self, width: f32) {
        self.width = clamp_width(width);
    }

    pub fn set_active_panel(&mut self, panel: Option<RightDockPanel>) {
        self.active_panel = panel;
        self.collapsed = panel.is_none();
    }

    pub fn toggle_panel(&mut self, panel: RightDockPanel) {
        if self.collapsed {
            self.active_panel = Some(panel);
            self.collapsed = false;
        } else if self.active_panel == Some(panel) {
            self.collapsed = true;
        } else {
            self.active_panel = Some(panel);
        }
    }

    pub fn set_collapsed(&mut self, collapsed: bool) {
        self.collapsed = collapsed;
    }

    pub fn toggle_collapsed(&mut self) {
        self.collapsed = !self.collapsed;
    }

    pub fn focus_search(&mut self) {
        self.active_panel = Some(RightDockPanel::Search);
        self.collapsed = false;
        self.search_focus_generation = self.search_focus_generation.wrapping_add(1);
    }

    pub fn repair(&mut self) {
        self.set_width(self.width);
        if !self.collapsed && self.active_panel.is_none() {
            self.active_panel = Some(RightDockPanel::FileTree);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceChromeState {
    #[serde(default)]
    pub left_dock: LeftDockState,
    #[serde(default)]
    pub right_dock: RightDockState,
}

impl WorkspaceChromeState {
    pub fn repair(&mut self) {
        self.left_dock.repair();
        self.right_dock.repair();
    }
}

pub fn clamp_width(width: f32) -> f32 {
    if !width.is_finite() {
        return DEFAULT_DOCK_WIDTH;
    }
    width.round().clamp(MIN_DOCK_WIDTH, MAX_DOCK_WIDTH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_agent_restores_files_even_when_collapsed() {
        for collapsed in [true, false] {
            let dock: RightDockState = serde_json::from_value(
                serde_json::json!({"active_panel":"agent", "width":411.0,"collapsed":collapsed}),
            )
            .unwrap();
            assert_eq!(dock.active_panel, Some(RightDockPanel::FileTree));
            assert_eq!(dock.width, 411.0);
            assert_eq!(dock.collapsed, collapsed);
        }
    }

    #[test]
    fn dock_width_matches_original_bounds_and_rounding() {
        assert_eq!(clamp_width(199.0), 200.0);
        assert_eq!(clamp_width(333.6), 334.0);
        assert_eq!(clamp_width(601.0), 600.0);
        assert_eq!(clamp_width(f32::NAN), DEFAULT_DOCK_WIDTH);
    }

    #[test]
    fn left_collapse_removes_the_entire_dock_and_restores_projects() {
        let mut dock = LeftDockState::default();
        dock.toggle_collapsed();
        assert!(dock.collapsed);
        assert_eq!(dock.active_panel, None);
        dock.toggle_collapsed();
        assert!(!dock.collapsed);
        assert_eq!(dock.active_panel, Some(LeftDockPanel::Projects));
    }

    #[test]
    fn right_panel_toggle_preserves_the_last_panel_while_collapsed() {
        let mut dock = RightDockState::default();
        dock.toggle_panel(RightDockPanel::Search);
        assert_eq!(dock.active_panel, Some(RightDockPanel::Search));
        assert!(!dock.collapsed);
        dock.toggle_panel(RightDockPanel::Search);
        assert!(dock.collapsed);
        assert_eq!(dock.active_panel, Some(RightDockPanel::Search));
        dock.toggle_collapsed();
        assert!(!dock.collapsed);
        assert_eq!(dock.active_panel, Some(RightDockPanel::Search));
    }

    #[test]
    fn explicit_search_selection_reissues_focus() {
        let mut dock = RightDockState::default();
        dock.focus_search();
        dock.focus_search();
        assert_eq!(dock.search_focus_generation, 2);
        assert_eq!(dock.active_panel, Some(RightDockPanel::Search));
        assert!(!dock.collapsed);
    }
}
