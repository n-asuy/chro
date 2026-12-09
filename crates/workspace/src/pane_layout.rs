//! Persistent binary pane tree and tab reducer. The data model follows the
//! pinned desktop implementation: every leaf owns a tab strip, every split has
//! exactly two children, and all mutations preserve a valid focus target.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use server_contract::{ProjectId as ServerProjectId, RunId, TaskId};

use crate::ids::{BrowserViewId, PaneId, SplitId, TabId};

pub const MIN_SPLIT_PERCENT: f32 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitDirection {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropEdge {
    Center,
    Left,
    Right,
    Top,
    Bottom,
}

/// Every center-area surface in the baseline. `Recovery` keeps a persisted
/// unknown surface visible and closable instead of dropping user layout data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum TabKind {
    Overview,
    Session {
        #[serde(default)]
        task_id: Option<TaskId>,
        #[serde(default)]
        run_id: Option<RunId>,
    },
    File {
        path: String,
        #[serde(default)]
        task_run_id: Option<RunId>,
    },
    Diff {
        run_id: RunId,
    },
    ProjectDiff {
        project_id: ServerProjectId,
    },
    Browser {
        #[serde(default)]
        browser_id: Option<BrowserViewId>,
        #[serde(default)]
        url: Option<String>,
    },
    CdpBrowser {
        #[serde(default)]
        browser_id: Option<BrowserViewId>,
        #[serde(default)]
        url: Option<String>,
    },
    /// A destination terminal extension. The descriptor survives layout
    /// persistence; the process itself is recreated from `cwd` on restore.
    Terminal {
        terminal_id: uuid::Uuid,
        cwd: String,
    },
    Settings,
    Skills,
    /// Every scheduled automation across projects.
    Automations,
    Gallery {
        #[serde(default)]
        task_run_id: Option<RunId>,
    },
    Recovery {
        original_type: String,
        #[serde(default)]
        payload: Value,
    },
}

impl TabKind {
    pub fn logical_key(&self) -> String {
        match self {
            Self::Overview => "overview".into(),
            Self::Session {
                task_id: Some(task_id),
                ..
            } => format!("session:{task_id}"),
            Self::Session { task_id: None, .. } => "session:new".into(),
            Self::File {
                path,
                task_run_id: Some(run_id),
            } => format!("file:{run_id}:{path}"),
            Self::File {
                path,
                task_run_id: None,
            } => format!("file:{path}"),
            Self::Diff { run_id } => format!("diff:{run_id}"),
            Self::ProjectDiff { project_id } => format!("project-diff:{project_id}"),
            Self::Browser {
                browser_id: Some(id),
                ..
            } => format!("browser:{id}"),
            Self::Browser {
                browser_id: None, ..
            } => "browser:new".into(),
            Self::CdpBrowser {
                browser_id: Some(id),
                ..
            } => format!("cdp-browser:{id}"),
            Self::CdpBrowser {
                browser_id: None, ..
            } => "cdp-browser:new".into(),
            Self::Terminal { terminal_id, .. } => format!("terminal:{terminal_id}"),
            Self::Settings => "settings".into(),
            Self::Skills => "skills".into(),
            Self::Automations => "automations".into(),
            Self::Gallery {
                task_run_id: Some(run_id),
            } => format!("gallery:{run_id}"),
            Self::Gallery { task_run_id: None } => "gallery".into(),
            Self::Recovery { original_type, .. } => format!("recovery:{original_type}"),
        }
    }

    pub const fn is_duplicable(&self) -> bool {
        matches!(self, Self::Browser { .. } | Self::CdpBrowser { .. })
    }

    pub fn default_title(&self) -> String {
        match self {
            Self::Overview => "Home".into(),
            Self::Session {
                task_id: Some(_), ..
            } => "Session".into(),
            Self::Session { task_id: None, .. } => "New session".into(),
            Self::File { path, .. } => path
                .rsplit('/')
                .next()
                .filter(|name| !name.is_empty())
                .unwrap_or(path)
                .to_string(),
            Self::Diff { .. } => "Diff".into(),
            Self::ProjectDiff { .. } => "Working changes".into(),
            Self::Browser { .. } => "Browser".into(),
            Self::CdpBrowser { .. } => "CDP Browser".into(),
            Self::Terminal { .. } => "Terminal".into(),
            Self::Settings => "Settings".into(),
            Self::Skills => "Skills".into(),
            Self::Automations => "Automations".into(),
            Self::Gallery { .. } => "Gallery".into(),
            Self::Recovery { original_type, .. } => format!("Unavailable: {original_type}"),
        }
    }

    pub const fn icon_name(&self) -> Option<&'static str> {
        match self {
            Self::Overview => Some("house"),
            Self::Session { .. } => None,
            Self::File { .. } => Some("file-text"),
            Self::Diff { .. } | Self::ProjectDiff { .. } => Some("file-diff"),
            Self::Browser { .. } | Self::CdpBrowser { .. } => Some("laptop"),
            Self::Terminal { .. } => Some("terminal"),
            Self::Settings => Some("settings"),
            Self::Skills => Some("sparkles"),
            Self::Automations => Some("calendar-check"),
            Self::Gallery { .. } => Some("image"),
            Self::Recovery { .. } => Some("asterisk"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    pub id: TabId,
    pub kind: TabKind,
    pub title: String,
    #[serde(default)]
    pub icon_name: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub dirty: bool,
    #[serde(default)]
    pub loading: bool,
}

impl Tab {
    pub fn new(kind: TabKind) -> Self {
        let title = kind.default_title();
        Self {
            id: TabId::new(),
            kind,
            title,
            icon_name: None,
            pinned: false,
            dirty: false,
            loading: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaneLeaf {
    pub id: PaneId,
    #[serde(default)]
    pub tabs: Vec<Tab>,
    #[serde(default)]
    pub active_tab_id: Option<TabId>,
}

impl PaneLeaf {
    pub fn empty() -> Self {
        Self {
            id: PaneId::new(),
            tabs: Vec::new(),
            active_tab_id: None,
        }
    }

    pub fn with_tab(tab: Tab) -> Self {
        Self {
            id: PaneId::new(),
            active_tab_id: Some(tab.id),
            tabs: vec![tab],
        }
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        let id = self.active_tab_id?;
        self.tabs.iter().find(|tab| tab.id == id)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaneSplit {
    pub id: SplitId,
    pub direction: SplitDirection,
    /// Percentages summing to 100. The first child is left/top.
    pub sizes: [f32; 2],
    pub children: Box<[PaneNode; 2]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "node", rename_all = "lowercase")]
pub enum PaneNode {
    Leaf(PaneLeaf),
    Split(PaneSplit),
}

impl PaneNode {
    fn first_leaf(&self) -> &PaneLeaf {
        match self {
            Self::Leaf(leaf) => leaf,
            Self::Split(split) => split.children[0].first_leaf(),
        }
    }

    fn collect_leaves<'a>(&'a self, out: &mut Vec<&'a PaneLeaf>) {
        match self {
            Self::Leaf(leaf) => out.push(leaf),
            Self::Split(split) => {
                split.children[0].collect_leaves(out);
                split.children[1].collect_leaves(out);
            }
        }
    }

    fn find_leaf(&self, id: PaneId) -> Option<&PaneLeaf> {
        match self {
            Self::Leaf(leaf) => (leaf.id == id).then_some(leaf),
            Self::Split(split) => split.children[0]
                .find_leaf(id)
                .or_else(|| split.children[1].find_leaf(id)),
        }
    }

    fn find_leaf_mut(&mut self, id: PaneId) -> Option<&mut PaneLeaf> {
        match self {
            Self::Leaf(leaf) => (leaf.id == id).then_some(leaf),
            Self::Split(split) => {
                if split.children[0].find_leaf(id).is_some() {
                    split.children[0].find_leaf_mut(id)
                } else {
                    split.children[1].find_leaf_mut(id)
                }
            }
        }
    }

    fn find_tab(&self, tab_id: TabId) -> Option<(PaneId, &Tab)> {
        match self {
            Self::Leaf(leaf) => leaf
                .tabs
                .iter()
                .find(|tab| tab.id == tab_id)
                .map(|tab| (leaf.id, tab)),
            Self::Split(split) => split.children[0]
                .find_tab(tab_id)
                .or_else(|| split.children[1].find_tab(tab_id)),
        }
    }

    fn find_tab_by_key(&self, key: &str) -> Option<(PaneId, &Tab)> {
        match self {
            Self::Leaf(leaf) => leaf
                .tabs
                .iter()
                .find(|tab| tab.kind.logical_key() == key)
                .map(|tab| (leaf.id, tab)),
            Self::Split(split) => split.children[0]
                .find_tab_by_key(key)
                .or_else(|| split.children[1].find_tab_by_key(key)),
        }
    }

    fn remove_leaf(self, target: PaneId) -> Option<Self> {
        match self {
            Self::Leaf(leaf) => (leaf.id != target).then_some(Self::Leaf(leaf)),
            Self::Split(split) => {
                let [first, second] = *split.children;
                let first = first.remove_leaf(target);
                let second = second.remove_leaf(target);
                match (first, second) {
                    (Some(first), Some(second)) => Some(Self::Split(PaneSplit {
                        children: Box::new([first, second]),
                        ..split
                    })),
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            }
        }
    }

    fn split_leaf(
        &mut self,
        target: PaneId,
        direction: SplitDirection,
        before: bool,
    ) -> Option<PaneId> {
        match self {
            Self::Leaf(leaf) if leaf.id == target => {
                let existing = std::mem::replace(leaf, PaneLeaf::empty());
                let fresh = PaneLeaf::empty();
                let fresh_id = fresh.id;
                let children = if before {
                    [Self::Leaf(fresh), Self::Leaf(existing)]
                } else {
                    [Self::Leaf(existing), Self::Leaf(fresh)]
                };
                *self = Self::Split(PaneSplit {
                    id: SplitId::new(),
                    direction,
                    sizes: [50.0, 50.0],
                    children: Box::new(children),
                });
                Some(fresh_id)
            }
            Self::Leaf(_) => None,
            Self::Split(split) => {
                if split.children[0].find_leaf(target).is_some() {
                    split.children[0].split_leaf(target, direction, before)
                } else {
                    split.children[1].split_leaf(target, direction, before)
                }
            }
        }
    }

    fn resize_split(&mut self, split_id: SplitId, sizes: [f32; 2]) -> bool {
        match self {
            Self::Leaf(_) => false,
            Self::Split(split) if split.id == split_id => {
                split.sizes = normalize_sizes(sizes);
                true
            }
            Self::Split(split) => {
                split.children[0].resize_split(split_id, sizes)
                    || split.children[1].resize_split(split_id, sizes)
            }
        }
    }

    fn split_container_extent(&self, split_id: SplitId, width: f32, height: f32) -> Option<f32> {
        match self {
            Self::Leaf(_) => None,
            Self::Split(split) => {
                if split.id == split_id {
                    return Some(match split.direction {
                        SplitDirection::Horizontal => width,
                        SplitDirection::Vertical => height,
                    });
                }
                split
                    .children
                    .iter()
                    .zip(split.sizes)
                    .find_map(|(child, percent)| {
                        let fraction = percent / 100.0;
                        let (child_width, child_height) = match split.direction {
                            SplitDirection::Horizontal => (width * fraction, height),
                            SplitDirection::Vertical => (width, height * fraction),
                        };
                        child.split_container_extent(split_id, child_width, child_height)
                    })
            }
        }
    }

    fn repair(
        &mut self,
        pane_ids: &mut HashSet<PaneId>,
        split_ids: &mut HashSet<SplitId>,
        tab_ids: &mut HashSet<TabId>,
    ) {
        match self {
            Self::Leaf(leaf) => {
                if !pane_ids.insert(leaf.id) {
                    leaf.id = PaneId::new();
                    pane_ids.insert(leaf.id);
                }
                for tab in &mut leaf.tabs {
                    if !tab_ids.insert(tab.id) {
                        tab.id = TabId::new();
                        tab_ids.insert(tab.id);
                    }
                    if tab.title.trim().is_empty() {
                        tab.title = tab.kind.default_title();
                    }
                }
                if !leaf
                    .active_tab_id
                    .is_some_and(|id| leaf.tabs.iter().any(|tab| tab.id == id))
                {
                    leaf.active_tab_id = leaf.tabs.first().map(|tab| tab.id);
                }
            }
            Self::Split(split) => {
                if !split_ids.insert(split.id) {
                    split.id = SplitId::new();
                    split_ids.insert(split.id);
                }
                split.sizes = normalize_sizes(split.sizes);
                split.children[0].repair(pane_ids, split_ids, tab_ids);
                split.children[1].repair(pane_ids, split_ids, tab_ids);
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PaneLayout {
    pub root: PaneNode,
    pub focused_pane_id: PaneId,
    /// Tabs that have held focus, oldest first and the focused tab last.
    /// Closing the focused tab returns to the entry before it, so closing
    /// walks back through what the user actually viewed rather than the
    /// tab-strip order.
    #[serde(skip)]
    focus_history: Vec<TabId>,
}

/// The history is how a layout got here, not what it is.
impl PartialEq for PaneLayout {
    fn eq(&self, other: &Self) -> bool {
        self.root == other.root && self.focused_pane_id == other.focused_pane_id
    }
}

impl Default for PaneLayout {
    fn default() -> Self {
        let leaf = PaneLeaf::empty();
        Self {
            focused_pane_id: leaf.id,
            root: PaneNode::Leaf(leaf),
            focus_history: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct OpenTabOptions {
    pub title: Option<String>,
    pub icon_name: Option<String>,
    pub target_pane_id: Option<PaneId>,
    pub activate: bool,
    pub fresh_session: bool,
}

impl Default for OpenTabOptions {
    fn default() -> Self {
        Self {
            title: None,
            icon_name: None,
            target_pane_id: None,
            activate: true,
            fresh_session: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenTabResult {
    pub tab_id: TabId,
    pub created: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabPatch {
    pub title: Option<String>,
    pub icon_name: Option<Option<String>>,
    pub pinned: Option<bool>,
    pub dirty: Option<bool>,
    pub loading: Option<bool>,
}

impl PaneLayout {
    pub fn with_tab(tab: Tab) -> Self {
        let leaf = PaneLeaf::with_tab(tab);
        Self {
            focused_pane_id: leaf.id,
            root: PaneNode::Leaf(leaf),
            focus_history: Vec::new(),
        }
    }

    pub fn leaves(&self) -> Vec<&PaneLeaf> {
        let mut leaves = Vec::new();
        self.root.collect_leaves(&mut leaves);
        leaves
    }

    pub fn pane_count(&self) -> usize {
        self.leaves().len()
    }

    pub fn focused_leaf(&self) -> &PaneLeaf {
        self.root
            .find_leaf(self.focused_pane_id)
            .unwrap_or_else(|| self.root.first_leaf())
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.focused_leaf().active_tab()
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut Tab> {
        let leaf = self.root.find_leaf_mut(self.focused_pane_id)?;
        let id = leaf.active_tab_id?;
        leaf.tabs.iter_mut().find(|tab| tab.id == id)
    }

    pub fn tab(&self, tab_id: TabId) -> Option<&Tab> {
        self.root.find_tab(tab_id).map(|(_, tab)| tab)
    }

    /// The pane a tab lives in, for callers that need to activate it.
    pub fn pane_of(&self, tab_id: TabId) -> Option<PaneId> {
        self.root.find_tab(tab_id).map(|(pane_id, _)| pane_id)
    }

    pub fn tabs(&self) -> Vec<&Tab> {
        self.leaves()
            .into_iter()
            .flat_map(|leaf| leaf.tabs.iter())
            .collect()
    }

    /// Materialize a tabless pane's draft without changing its composer identity.
    pub fn insert_tab(&mut self, pane_id: PaneId, tab: Tab) -> bool {
        let Some(leaf) = self.root.find_leaf_mut(pane_id) else {
            return false;
        };
        leaf.active_tab_id = Some(tab.id);
        leaf.tabs.push(tab);
        self.focused_pane_id = pane_id;
        self.record_focus();
        true
    }

    pub fn open_tab(&mut self, kind: TabKind, options: OpenTabOptions) -> OpenTabResult {
        let fresh_session =
            options.fresh_session && matches!(kind, TabKind::Session { task_id: None, .. });
        if !kind.is_duplicable() && !fresh_session {
            let key = kind.logical_key();
            let focused = self
                .focused_leaf()
                .active_tab()
                .filter(|tab| tab.kind.logical_key() == key)
                .map(|tab| (self.focused_leaf().id, tab));
            if let Some((pane_id, existing)) = focused.or_else(|| self.root.find_tab_by_key(&key)) {
                let tab_id = existing.id;
                if options.activate {
                    self.activate_tab(pane_id, tab_id);
                }
                return OpenTabResult {
                    tab_id,
                    created: false,
                };
            }
        }

        let mut tab = Tab::new(kind);
        if let Some(title) = options.title {
            tab.title = title;
        }
        tab.icon_name = options.icon_name;
        let tab_id = tab.id;
        let requested_pane = options.target_pane_id.unwrap_or(self.focused_pane_id);
        let pane_id = self
            .root
            .find_leaf(requested_pane)
            .map(|leaf| leaf.id)
            .unwrap_or_else(|| self.root.first_leaf().id);
        let leaf = self
            .root
            .find_leaf_mut(pane_id)
            .expect("resolved pane must remain present");
        leaf.tabs.push(tab);
        if options.activate {
            leaf.active_tab_id = Some(tab_id);
            self.focused_pane_id = pane_id;
        }
        self.record_focus();
        OpenTabResult {
            tab_id,
            created: true,
        }
    }

    pub fn close_tab(&mut self, tab_id: TabId) -> bool {
        let Some((owner_id, _)) = self.root.find_tab(tab_id) else {
            return false;
        };
        self.record_focus();
        self.focus_history.retain(|id| *id != tab_id);
        let (remaining, next_active, closing_active) = {
            let owner = self
                .root
                .find_leaf(owner_id)
                .expect("tab owner must remain present");
            let closing_index = owner
                .tabs
                .iter()
                .position(|tab| tab.id == tab_id)
                .expect("owner was found by tab");
            let remaining: Vec<Tab> = owner
                .tabs
                .iter()
                .filter(|tab| tab.id != tab_id)
                .cloned()
                .collect();
            let closing_active = owner.active_tab_id == Some(tab_id);
            let next_active = if closing_active {
                self.focus_history
                    .iter()
                    .rev()
                    .find_map(|id| remaining.iter().find(|tab| tab.id == *id))
                    .or_else(|| remaining.get(closing_index))
                    .or_else(|| closing_index.checked_sub(1).and_then(|i| remaining.get(i)))
                    .or_else(|| remaining.first())
                    .map(|tab| tab.id)
            } else {
                owner.active_tab_id
            };
            (remaining, next_active, closing_active)
        };

        if remaining.is_empty() {
            if self.pane_count() == 1 {
                let owner = self
                    .root
                    .find_leaf_mut(owner_id)
                    .expect("sole pane must remain present");
                owner.tabs.clear();
                owner.active_tab_id = None;
            } else {
                let old_root = std::mem::replace(&mut self.root, PaneNode::Leaf(PaneLeaf::empty()));
                self.root = old_root
                    .remove_leaf(owner_id)
                    .unwrap_or_else(|| PaneNode::Leaf(PaneLeaf::empty()));
                if self.focused_pane_id == owner_id {
                    self.focused_pane_id = self.root.first_leaf().id;
                }
            }
        } else {
            let owner = self
                .root
                .find_leaf_mut(owner_id)
                .expect("non-empty pane must remain present");
            owner.tabs = remaining;
            owner.active_tab_id = next_active;
        }

        // The previously viewed tab may live in another pane (a file opened
        // from a session into a split); focus follows it there.
        if let Some(previous) = self
            .focus_history
            .last()
            .copied()
            .filter(|_| closing_active)
        {
            if let Some(pane_id) = self.pane_of(previous) {
                self.activate_tab(pane_id, previous);
            }
        }
        self.record_focus();
        true
    }

    pub fn close_others(&mut self, tab_id: TabId) -> bool {
        let Some((owner_id, _)) = self.root.find_tab(tab_id) else {
            return false;
        };
        let leaf = self
            .root
            .find_leaf_mut(owner_id)
            .expect("tab owner must remain present");
        leaf.tabs.retain(|tab| tab.id == tab_id || tab.pinned);
        leaf.active_tab_id = Some(tab_id);
        self.focused_pane_id = owner_id;
        self.record_focus();
        true
    }

    pub fn close_to_right(&mut self, tab_id: TabId) -> bool {
        let Some((owner_id, _)) = self.root.find_tab(tab_id) else {
            return false;
        };
        let leaf = self
            .root
            .find_leaf_mut(owner_id)
            .expect("tab owner must remain present");
        let Some(index) = leaf.tabs.iter().position(|tab| tab.id == tab_id) else {
            return false;
        };
        let active_will_close = leaf
            .active_tab_id
            .and_then(|active| leaf.tabs.iter().position(|tab| tab.id == active))
            .is_some_and(|active| active > index);
        leaf.tabs
            .retain_with_index(|position, tab| position <= index || tab.pinned);
        if active_will_close {
            leaf.active_tab_id = Some(tab_id);
        }
        true
    }

    pub fn close_all_in_pane(&mut self, pane_id: PaneId) -> bool {
        let Some(owner) = self.root.find_leaf(pane_id) else {
            return false;
        };
        let pinned: Vec<Tab> = owner
            .tabs
            .iter()
            .filter(|tab| tab.pinned)
            .cloned()
            .collect();
        if !pinned.is_empty() || self.pane_count() == 1 {
            let owner = self
                .root
                .find_leaf_mut(pane_id)
                .expect("pane must remain present");
            owner.tabs = pinned;
            owner.active_tab_id = owner.tabs.first().map(|tab| tab.id);
        } else {
            let old_root = std::mem::replace(&mut self.root, PaneNode::Leaf(PaneLeaf::empty()));
            self.root = old_root
                .remove_leaf(pane_id)
                .unwrap_or_else(|| PaneNode::Leaf(PaneLeaf::empty()));
            if self.focused_pane_id == pane_id {
                self.focused_pane_id = self.root.first_leaf().id;
            }
        }
        self.record_focus();
        true
    }

    pub fn activate_tab(&mut self, pane_id: PaneId, tab_id: TabId) -> bool {
        let Some(leaf) = self.root.find_leaf_mut(pane_id) else {
            return false;
        };
        if !leaf.tabs.iter().any(|tab| tab.id == tab_id) {
            return false;
        }
        leaf.active_tab_id = Some(tab_id);
        self.focused_pane_id = pane_id;
        self.record_focus();
        true
    }

    pub fn focus_pane(&mut self, pane_id: PaneId) -> bool {
        if self.root.find_leaf(pane_id).is_none() {
            return false;
        }
        self.focused_pane_id = pane_id;
        self.record_focus();
        true
    }

    pub fn move_tab(
        &mut self,
        tab_id: TabId,
        target_pane_id: PaneId,
        index: Option<usize>,
    ) -> bool {
        let Some((owner_id, tab)) = self.root.find_tab(tab_id) else {
            return false;
        };
        let tab = tab.clone();
        if self.root.find_leaf(target_pane_id).is_none() {
            return false;
        }

        if owner_id == target_pane_id {
            let leaf = self
                .root
                .find_leaf_mut(owner_id)
                .expect("tab owner must remain present");
            leaf.tabs.retain(|candidate| candidate.id != tab_id);
            let insertion = index.unwrap_or(leaf.tabs.len()).min(leaf.tabs.len());
            leaf.tabs.insert(insertion, tab);
            leaf.active_tab_id = Some(tab_id);
            self.focused_pane_id = owner_id;
            self.record_focus();
            return true;
        }

        self.remove_tab_from_leaf(owner_id, tab_id);
        if self
            .root
            .find_leaf(owner_id)
            .is_some_and(|leaf| leaf.tabs.is_empty())
            && self.pane_count() > 1
        {
            let old_root = std::mem::replace(&mut self.root, PaneNode::Leaf(PaneLeaf::empty()));
            self.root = old_root
                .remove_leaf(owner_id)
                .unwrap_or_else(|| PaneNode::Leaf(PaneLeaf::empty()));
        }
        let Some(destination) = self.root.find_leaf_mut(target_pane_id) else {
            return false;
        };
        let insertion = index
            .unwrap_or(destination.tabs.len())
            .min(destination.tabs.len());
        destination.tabs.insert(insertion, tab);
        destination.active_tab_id = Some(tab_id);
        self.focused_pane_id = target_pane_id;
        self.record_focus();
        true
    }

    pub fn split_with_tab(
        &mut self,
        source_tab_id: TabId,
        target_pane_id: PaneId,
        edge: DropEdge,
    ) -> bool {
        if edge == DropEdge::Center {
            return self.move_tab(source_tab_id, target_pane_id, None);
        }
        let Some((owner_id, source_tab)) = self.root.find_tab(source_tab_id) else {
            return false;
        };
        let source_tab = source_tab.clone();
        if self.root.find_leaf(target_pane_id).is_none() {
            return false;
        }
        let direction = match edge {
            DropEdge::Left | DropEdge::Right => SplitDirection::Horizontal,
            DropEdge::Top | DropEdge::Bottom => SplitDirection::Vertical,
            DropEdge::Center => unreachable!("center was handled above"),
        };
        let before = matches!(edge, DropEdge::Left | DropEdge::Top);
        let Some(fresh_id) = self.root.split_leaf(target_pane_id, direction, before) else {
            return false;
        };

        self.remove_tab_from_leaf(owner_id, source_tab_id);
        if self
            .root
            .find_leaf(owner_id)
            .is_some_and(|leaf| leaf.tabs.is_empty())
            && owner_id != fresh_id
            && self.pane_count() > 1
        {
            let old_root = std::mem::replace(&mut self.root, PaneNode::Leaf(PaneLeaf::empty()));
            self.root = old_root
                .remove_leaf(owner_id)
                .unwrap_or_else(|| PaneNode::Leaf(PaneLeaf::empty()));
        }
        let Some(fresh) = self.root.find_leaf_mut(fresh_id) else {
            return false;
        };
        fresh.tabs = vec![source_tab];
        fresh.active_tab_id = Some(source_tab_id);
        self.focused_pane_id = fresh_id;
        self.record_focus();
        true
    }

    pub fn resize_split(&mut self, split_id: SplitId, sizes: [f32; 2]) -> bool {
        self.root.resize_split(split_id, sizes)
    }

    /// Pixel extent of a split's own container, derived from the root content
    /// bounds and every ancestor percentage. This keeps pointer resize exact
    /// for nested layouts and for workspaces narrowed by docks.
    pub fn split_container_extent(
        &self,
        split_id: SplitId,
        root_width: f32,
        root_height: f32,
    ) -> Option<f32> {
        self.root
            .split_container_extent(split_id, root_width, root_height)
    }

    pub fn patch_tab(&mut self, tab_id: TabId, patch: TabPatch) -> bool {
        let Some((owner_id, _)) = self.root.find_tab(tab_id) else {
            return false;
        };
        let leaf = self
            .root
            .find_leaf_mut(owner_id)
            .expect("tab owner must remain present");
        let tab = leaf
            .tabs
            .iter_mut()
            .find(|tab| tab.id == tab_id)
            .expect("tab was found in owner");
        if let Some(title) = patch.title {
            tab.title = title;
        }
        if let Some(icon_name) = patch.icon_name {
            tab.icon_name = icon_name;
        }
        if let Some(pinned) = patch.pinned {
            tab.pinned = pinned;
        }
        if let Some(dirty) = patch.dirty {
            tab.dirty = dirty;
        }
        if let Some(loading) = patch.loading {
            tab.loading = loading;
        }
        true
    }

    /// Point a tab at something else without touching its label. Titles carry
    /// names the user recognises (a chat title, a page title) that the kind
    /// cannot reconstruct, so callers that want a new label set one themselves.
    pub fn set_tab_kind(&mut self, tab_id: TabId, kind: TabKind) -> bool {
        let Some((owner_id, _)) = self.root.find_tab(tab_id) else {
            return false;
        };
        let leaf = self
            .root
            .find_leaf_mut(owner_id)
            .expect("tab owner must remain present");
        let tab = leaf
            .tabs
            .iter_mut()
            .find(|tab| tab.id == tab_id)
            .expect("tab was found in owner");
        tab.kind = kind;
        true
    }

    pub fn set_tab_title(&mut self, tab_id: TabId, title: impl Into<String>) -> bool {
        self.patch_tab(
            tab_id,
            TabPatch {
                title: Some(title.into()),
                ..TabPatch::default()
            },
        )
    }

    /// Repair stale or partially corrupt persisted data without discarding the
    /// whole workspace. Returns whether the serialized representation changed.
    pub fn repair(&mut self) -> bool {
        let before = serde_json::to_value(&*self).ok();
        self.root.repair(
            &mut HashSet::new(),
            &mut HashSet::new(),
            &mut HashSet::new(),
        );
        if self.root.find_leaf(self.focused_pane_id).is_none() {
            self.focused_pane_id = self.root.first_leaf().id;
        }
        self.focus_history.clear();
        before != serde_json::to_value(&*self).ok()
    }

    /// Move the focused tab to the end of the history and drop tabs that no
    /// longer exist, so every way of focusing a tab feeds the same timeline.
    fn record_focus(&mut self) {
        let focused = self.focused_leaf().active_tab_id;
        let live = self
            .tabs()
            .into_iter()
            .map(|tab| tab.id)
            .collect::<HashSet<_>>();
        self.focus_history
            .retain(|id| Some(*id) != focused && live.contains(id));
        self.focus_history.extend(focused);
    }

    fn remove_tab_from_leaf(&mut self, pane_id: PaneId, tab_id: TabId) {
        let Some(leaf) = self.root.find_leaf_mut(pane_id) else {
            return;
        };
        let closing_index = leaf.tabs.iter().position(|tab| tab.id == tab_id);
        leaf.tabs.retain(|tab| tab.id != tab_id);
        if leaf.active_tab_id == Some(tab_id) {
            leaf.active_tab_id = closing_index
                .and_then(|index| {
                    leaf.tabs
                        .get(index)
                        .or_else(|| index.checked_sub(1).and_then(|i| leaf.tabs.get(i)))
                })
                .or_else(|| leaf.tabs.first())
                .map(|tab| tab.id);
        }
    }
}

fn normalize_sizes(sizes: [f32; 2]) -> [f32; 2] {
    if !sizes[0].is_finite() || !sizes[1].is_finite() || sizes[0] + sizes[1] <= 0.0 {
        return [50.0, 50.0];
    }
    let first = (sizes[0] / (sizes[0] + sizes[1]) * 100.0)
        .clamp(MIN_SPLIT_PERCENT, 100.0 - MIN_SPLIT_PERCENT);
    [first, 100.0 - first]
}

trait RetainWithIndex<T> {
    fn retain_with_index(&mut self, predicate: impl FnMut(usize, &T) -> bool);
}

impl<T> RetainWithIndex<T> for Vec<T> {
    fn retain_with_index(&mut self, mut predicate: impl FnMut(usize, &T) -> bool) {
        let mut index = 0;
        self.retain(|value| {
            let keep = predicate(index, value);
            index += 1;
            keep
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn new_session_reuses_the_saved_draft_across_panes() {
        let mut layout = PaneLayout::default();
        let draft = layout.open_tab(
            TabKind::Session {
                task_id: None,
                run_id: None,
            },
            OpenTabOptions::default(),
        );
        layout.patch_tab(
            draft.tab_id,
            TabPatch {
                title: Some("Saved draft".into()),
                ..Default::default()
            },
        );
        let other = layout
            .open_tab(TabKind::Settings, OpenTabOptions::default())
            .tab_id;
        assert!(layout.split_with_tab(other, layout.focused_pane_id, DropEdge::Right));
        let reopened = layout.open_tab(
            TabKind::Session {
                task_id: None,
                run_id: None,
            },
            OpenTabOptions::default(),
        );
        assert_eq!(reopened.tab_id, draft.tab_id);
        assert!(!reopened.created);
        assert_eq!(layout.active_tab().unwrap().title, "Saved draft");
    }

    #[test]
    fn legacy_directory_draft_loads_as_a_plain_session() {
        let tab = Tab::new(TabKind::Session {
            task_id: None,
            run_id: None,
        });
        let mut saved = serde_json::to_value(&tab).unwrap();
        saved["home_dir"] = serde_json::json!("src/deep");
        let restored: Tab = serde_json::from_value(saved).unwrap();
        assert_eq!(restored, tab);
        assert!(serde_json::to_value(&restored)
            .unwrap()
            .get("home_dir")
            .is_none());
    }

    use super::*;
    use uuid::Uuid;

    fn task(number: u128) -> TaskId {
        TaskId::from_uuid(Uuid::from_u128(number))
    }

    fn run(number: u128) -> RunId {
        RunId::from_uuid(Uuid::from_u128(number))
    }

    fn session(number: u128) -> TabKind {
        TabKind::Session {
            task_id: Some(task(number)),
            run_id: None,
        }
    }

    #[test]
    fn resource_tabs_and_drafts_deduplicate_but_browsers_do_not() {
        let mut layout = PaneLayout::default();
        let first = layout.open_tab(session(1), OpenTabOptions::default());
        let duplicate = layout.open_tab(session(1), OpenTabOptions::default());
        assert_eq!(first.tab_id, duplicate.tab_id);
        assert!(!duplicate.created);

        let blank_a = layout.open_tab(
            TabKind::Session {
                task_id: None,
                run_id: None,
            },
            OpenTabOptions::default(),
        );
        let blank_b = layout.open_tab(
            TabKind::Session {
                task_id: None,
                run_id: None,
            },
            OpenTabOptions::default(),
        );
        assert_eq!(blank_a.tab_id, blank_b.tab_id);
        assert_eq!(layout.tabs().len(), 2);
        let browser = || TabKind::Browser {
            browser_id: None,
            url: None,
        };
        let a = layout.open_tab(browser(), OpenTabOptions::default());
        let b = layout.open_tab(browser(), OpenTabOptions::default());
        assert_ne!(a.tab_id, b.tab_id);
        assert_eq!(layout.tabs().len(), 4);
    }

    #[test]
    fn changing_a_tab_kind_keeps_the_title_the_tab_was_opened_with() {
        let mut layout = PaneLayout::default();
        let tab_id = layout
            .open_tab(
                session(1),
                OpenTabOptions {
                    title: Some("Ad review".into()),
                    ..OpenTabOptions::default()
                },
            )
            .tab_id;
        assert!(layout.set_tab_kind(
            tab_id,
            TabKind::Session {
                task_id: Some(task(1)),
                run_id: Some(run(2)),
            }
        ));
        assert_eq!(
            layout.tab(tab_id).map(|tab| tab.title.as_str()),
            Some("Ad review")
        );
    }

    #[test]
    fn closing_active_tab_prefers_the_same_index_then_the_left_neighbor() {
        let mut layout = PaneLayout::default();
        let a = layout
            .open_tab(session(1), OpenTabOptions::default())
            .tab_id;
        let b = layout
            .open_tab(session(2), OpenTabOptions::default())
            .tab_id;
        let c = layout
            .open_tab(session(3), OpenTabOptions::default())
            .tab_id;
        assert!(layout.activate_tab(layout.focused_pane_id, b));
        assert!(layout.close_tab(b));
        assert_eq!(layout.active_tab().map(|tab| tab.id), Some(c));
        assert!(layout.close_tab(c));
        assert_eq!(layout.active_tab().map(|tab| tab.id), Some(a));
    }

    #[test]
    fn pinned_tabs_survive_bulk_close_but_can_be_closed_explicitly() {
        let mut layout = PaneLayout::default();
        let pinned = layout
            .open_tab(session(1), OpenTabOptions::default())
            .tab_id;
        let other = layout
            .open_tab(session(2), OpenTabOptions::default())
            .tab_id;
        assert!(layout.patch_tab(
            pinned,
            TabPatch {
                pinned: Some(true),
                ..TabPatch::default()
            }
        ));
        assert!(layout.close_to_right(pinned));
        assert!(layout.tab(pinned).is_some());
        assert!(layout.tab(other).is_none());
        assert!(layout.close_tab(pinned));
        assert!(layout.tab(pinned).is_none());
    }

    #[test]
    fn close_others_keeps_the_target_and_pinned_neighbors() {
        let mut layout = PaneLayout::default();
        let pinned = layout
            .open_tab(session(1), OpenTabOptions::default())
            .tab_id;
        let target = layout
            .open_tab(session(2), OpenTabOptions::default())
            .tab_id;
        let removable = layout
            .open_tab(session(3), OpenTabOptions::default())
            .tab_id;
        assert!(layout.patch_tab(
            pinned,
            TabPatch {
                pinned: Some(true),
                ..TabPatch::default()
            }
        ));

        assert!(layout.close_others(target));
        assert!(layout.tab(pinned).is_some());
        assert!(layout.tab(target).is_some());
        assert!(layout.tab(removable).is_none());
        assert_eq!(layout.active_tab().map(|tab| tab.id), Some(target));
    }

    fn open(layout: &mut PaneLayout, kind: TabKind) -> TabId {
        layout.open_tab(kind, OpenTabOptions::default()).tab_id
    }

    #[test]
    fn transient_tab_close_returns_to_the_previous_screen() {
        let mut layout = PaneLayout::default();
        let session = open(&mut layout, session(1));
        let diff = open(&mut layout, TabKind::Diff { run_id: run(7) });
        assert_eq!(layout.active_tab().map(|tab| tab.id), Some(diff));
        assert!(layout.close_tab(diff));
        assert_eq!(layout.active_tab().map(|tab| tab.id), Some(session));
    }

    #[test]
    fn closing_a_refocused_tab_restores_the_tab_it_was_reopened_from() {
        let mut layout = PaneLayout::default();
        let session = open(&mut layout, session(1));
        let diff = open(&mut layout, TabKind::Diff { run_id: run(7) });
        let pane = layout.focused_pane_id;
        assert!(layout.activate_tab(pane, session));
        assert_eq!(open(&mut layout, TabKind::Diff { run_id: run(7) }), diff);
        assert!(layout.close_tab(diff));
        assert_eq!(layout.active_tab().map(|tab| tab.id), Some(session));
    }

    #[test]
    fn closing_returns_to_the_previously_viewed_tab_not_the_neighbor() {
        let mut layout = PaneLayout::default();
        let a = open(&mut layout, session(1));
        open(&mut layout, session(2));
        let c = open(&mut layout, session(3));
        let pane = layout.focused_pane_id;
        assert!(layout.activate_tab(pane, a));
        assert!(layout.activate_tab(pane, c));
        assert!(layout.close_tab(c));
        assert_eq!(layout.active_tab().map(|tab| tab.id), Some(a));
    }

    #[test]
    fn repeated_closes_walk_back_through_the_focus_history() {
        let mut layout = PaneLayout::default();
        let a = open(&mut layout, session(1));
        let b = open(&mut layout, session(2));
        let c = open(&mut layout, session(3));
        let d = open(&mut layout, session(4));
        let pane = layout.focused_pane_id;
        for id in [b, d, a] {
            assert!(layout.activate_tab(pane, id));
        }
        assert!(layout.close_tab(a));
        assert_eq!(layout.active_tab().map(|tab| tab.id), Some(d));
        assert!(layout.close_tab(d));
        assert_eq!(layout.active_tab().map(|tab| tab.id), Some(b));
        assert!(layout.close_tab(b));
        assert_eq!(layout.active_tab().map(|tab| tab.id), Some(c));
    }

    #[test]
    fn focus_returns_to_the_previous_pane_when_the_closed_tab_was_opened_from_it() {
        let mut layout = PaneLayout::default();
        let session = open(&mut layout, session(1));
        let file = open(
            &mut layout,
            TabKind::File {
                path: "notes.md".into(),
                task_run_id: None,
            },
        );
        let session_pane = layout.focused_pane_id;
        assert!(layout.split_with_tab(file, session_pane, DropEdge::Right));
        let file_pane = layout.focused_pane_id;
        let other = open(&mut layout, TabKind::Settings);
        assert!(layout.activate_tab(session_pane, session));
        assert!(layout.activate_tab(file_pane, file));

        assert!(layout.close_tab(file));

        assert_eq!(layout.focused_pane_id, session_pane);
        assert_eq!(layout.active_tab().map(|tab| tab.id), Some(session));
        let file_leaf = layout.root.find_leaf(file_pane).expect("pane survives");
        assert_eq!(file_leaf.active_tab_id, Some(other));
    }

    #[test]
    fn focus_stays_put_when_an_unfocused_tab_closes() {
        let mut layout = PaneLayout::default();
        let a = open(&mut layout, session(1));
        let b = open(&mut layout, session(2));
        let pane = layout.focused_pane_id;
        assert!(layout.activate_tab(pane, a));
        assert!(layout.close_tab(b));
        assert_eq!(layout.active_tab().map(|tab| tab.id), Some(a));
    }

    #[test]
    fn closing_falls_back_to_the_neighbor_when_no_earlier_tab_was_viewed() {
        let mut layout = PaneLayout::default();
        open(&mut layout, session(1));
        let b = open(&mut layout, session(2));
        let c = open(&mut layout, session(3));
        let pane = layout.focused_pane_id;
        assert!(layout.activate_tab(pane, b));
        let mut restored: PaneLayout =
            serde_json::from_value(serde_json::to_value(&layout).unwrap()).unwrap();
        assert_eq!(restored, layout);
        assert!(restored.close_tab(b));
        assert_eq!(restored.active_tab().map(|tab| tab.id), Some(c));
    }

    #[test]
    fn reorder_and_cross_pane_move_are_atomic() {
        let mut layout = PaneLayout::default();
        let a = layout
            .open_tab(session(1), OpenTabOptions::default())
            .tab_id;
        let b = layout
            .open_tab(session(2), OpenTabOptions::default())
            .tab_id;
        let source_pane = layout.focused_pane_id;
        assert!(layout.move_tab(b, source_pane, Some(0)));
        assert_eq!(layout.focused_leaf().tabs[0].id, b);

        assert!(layout.split_with_tab(a, source_pane, DropEdge::Right));
        assert_eq!(layout.pane_count(), 2);
        assert_eq!(layout.focused_leaf().active_tab_id, Some(a));
        assert_eq!(layout.tabs().len(), 2);
    }

    #[test]
    fn empty_source_pane_collapses_after_cross_pane_move() {
        let mut layout = PaneLayout::with_tab(Tab::new(session(1)));
        let source_pane = layout.focused_pane_id;
        let tab_id = layout.active_tab().expect("tab").id;
        let second = layout
            .root
            .split_leaf(source_pane, SplitDirection::Horizontal, false);
        let second = second.expect("split");
        assert!(layout.move_tab(tab_id, second, None));
        assert_eq!(layout.pane_count(), 1);
        assert_eq!(layout.focused_pane_id, second);
    }

    #[test]
    fn split_resize_clamps_and_normalizes() {
        let mut layout = PaneLayout::with_tab(Tab::new(session(1)));
        let pane = layout.focused_pane_id;
        let tab = layout.active_tab().expect("tab").id;
        let extra = layout
            .open_tab(session(2), OpenTabOptions::default())
            .tab_id;
        assert!(layout.split_with_tab(extra, pane, DropEdge::Bottom));
        let PaneNode::Split(split) = &layout.root else {
            panic!("expected split");
        };
        let split_id = split.id;
        assert!(layout.resize_split(split_id, [1.0, 99.0]));
        let PaneNode::Split(split) = &layout.root else {
            panic!("expected split");
        };
        assert_eq!(split.sizes, [10.0, 90.0]);
        assert!(layout.tabs().iter().any(|candidate| candidate.id == tab));
    }

    #[test]
    fn nested_split_extent_follows_ancestor_percentages_and_direction() {
        let mut layout = PaneLayout::with_tab(Tab::new(session(1)));
        let root_pane = layout.focused_pane_id;
        let right_tab = layout
            .open_tab(session(2), OpenTabOptions::default())
            .tab_id;
        assert!(layout.split_with_tab(right_tab, root_pane, DropEdge::Right));
        let PaneNode::Split(root) = &layout.root else {
            panic!("expected horizontal root");
        };
        let root_split = root.id;

        let right_pane = layout.focused_pane_id;
        let bottom_tab = layout
            .open_tab(session(3), OpenTabOptions::default())
            .tab_id;
        assert!(layout.split_with_tab(bottom_tab, right_pane, DropEdge::Bottom));
        let PaneNode::Split(root) = &layout.root else {
            panic!("expected horizontal root");
        };
        let PaneNode::Split(vertical) = &root.children[1] else {
            panic!("expected nested vertical split");
        };
        let vertical_split = vertical.id;

        let bottom_pane = layout.focused_pane_id;
        let nested_right_tab = layout
            .open_tab(session(4), OpenTabOptions::default())
            .tab_id;
        assert!(layout.split_with_tab(nested_right_tab, bottom_pane, DropEdge::Right));
        let PaneNode::Split(root) = &layout.root else {
            panic!("expected horizontal root");
        };
        let PaneNode::Split(vertical) = &root.children[1] else {
            panic!("expected nested vertical split");
        };
        let PaneNode::Split(horizontal) = &vertical.children[1] else {
            panic!("expected third-level horizontal split");
        };

        assert_eq!(
            layout.split_container_extent(root_split, 1000.0, 700.0),
            Some(1000.0)
        );
        assert_eq!(
            layout.split_container_extent(vertical_split, 1000.0, 700.0),
            Some(700.0)
        );
        assert_eq!(
            layout.split_container_extent(horizontal.id, 1000.0, 700.0),
            Some(500.0)
        );
    }

    #[test]
    fn repair_fixes_invalid_focus_active_tab_sizes_and_duplicate_ids() {
        let tab = Tab::new(session(1));
        let duplicate = tab.clone();
        let pane_id = PaneId::new();
        let split_id = SplitId::new();
        let mut layout = PaneLayout {
            root: PaneNode::Split(PaneSplit {
                id: split_id,
                direction: SplitDirection::Horizontal,
                sizes: [f32::NAN, 0.0],
                children: Box::new([
                    PaneNode::Leaf(PaneLeaf {
                        id: pane_id,
                        tabs: vec![tab],
                        active_tab_id: Some(TabId::new()),
                    }),
                    PaneNode::Leaf(PaneLeaf {
                        id: pane_id,
                        tabs: vec![duplicate],
                        active_tab_id: None,
                    }),
                ]),
            }),
            focused_pane_id: PaneId::new(),
            focus_history: Vec::new(),
        };
        assert!(layout.repair());
        assert_eq!(layout.focused_pane_id, layout.root.first_leaf().id);
        let leaves = layout.leaves();
        assert_ne!(leaves[0].id, leaves[1].id);
        assert_ne!(leaves[0].tabs[0].id, leaves[1].tabs[0].id);
        assert_eq!(leaves[0].active_tab_id, Some(leaves[0].tabs[0].id));
        let PaneNode::Split(split) = &layout.root else {
            panic!("expected split");
        };
        assert_eq!(split.sizes, [50.0, 50.0]);
    }
}
