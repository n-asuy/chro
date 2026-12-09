//! The product's accessibility tree: shared UI projects its views into an
//! AccessKit tree with stable node identities, publishes it through the host
//! (`Runtime::accessibility_update`) and maps the actions assistive
//! technology sends back (`HostEvent::AccessibilityAction`) to its controls.
//! Attaching the tree to a platform window is the host's.

use std::collections::HashMap;

use accesskit::{
    Action, ActionData, ActionRequest, Live, Node, NodeId, Rect, Role, Toggled, Tree, TreeId,
    TreeUpdate,
};

const ROOT_ID: NodeId = NodeId(1);

#[derive(Clone, Debug, PartialEq)]
pub struct AccessibilityAction {
    pub control: String,
    pub action: Action,
    pub value: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NodeState {
    pub selected: bool,
    pub disabled: bool,
    pub busy: bool,
    pub modal: bool,
    pub expanded: Option<bool>,
    pub toggled: Option<bool>,
    pub live: Option<Live>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LogicalRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl LogicalRect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    fn accesskit(self) -> Rect {
        Rect::new(
            self.x,
            self.y,
            self.x + self.width.max(0.0),
            self.y + self.height.max(0.0),
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AccessibilitySnapshot {
    update: TreeUpdate,
    controls: HashMap<NodeId, String>,
    keys: HashMap<String, NodeId>,
}

impl AccessibilitySnapshot {
    /// The tree a window shows before its first view: an empty application
    /// root.
    pub fn initial_root() -> Self {
        SnapshotBuilder::new("Chro", LogicalRect::new(0.0, 0.0, 1100.0, 720.0)).finish()
    }

    /// The AccessKit tree the host attaches to the platform window.
    pub fn update(&self) -> &TreeUpdate {
        &self.update
    }

    /// The bounds published for the node with `control`, in device px.
    #[cfg(test)]
    pub fn bounds_of_control(&self, control: &str) -> Option<Rect> {
        let id = self
            .controls
            .iter()
            .find_map(|(id, candidate)| (candidate == control).then_some(*id))?;
        self.bounds_of(id)
    }

    /// The bounds published for the node with `key`, in device px.
    #[cfg(test)]
    pub fn bounds_of_key(&self, key: &str) -> Option<Rect> {
        self.bounds_of(*self.keys.get(key)?)
    }

    #[cfg(test)]
    fn bounds_of(&self, id: NodeId) -> Option<Rect> {
        self.update
            .nodes
            .iter()
            .find(|(node, _)| *node == id)
            .and_then(|(_, node)| node.bounds())
    }

    /// The tree as plain data for `chro desktop tree`: each node's role,
    /// label, value, state, and the control name assistive actions use,
    /// nested in the order laid out.
    pub fn outline(&self) -> serde_json::Value {
        let nodes: HashMap<NodeId, &Node> = self
            .update
            .nodes
            .iter()
            .map(|(id, node)| (*id, node))
            .collect();
        let root = self.update.tree.as_ref().map_or(ROOT_ID, |tree| tree.root);
        self.outline_node(root, &nodes, 0)
    }

    fn outline_node(
        &self,
        id: NodeId,
        nodes: &HashMap<NodeId, &Node>,
        depth: usize,
    ) -> serde_json::Value {
        // Deeper than any real layout; guards a malformed cycle.
        const MAX_DEPTH: usize = 64;
        let Some(node) = nodes.get(&id) else {
            return serde_json::Value::Null;
        };
        let mut out = serde_json::Map::new();
        out.insert("role".into(), format!("{:?}", node.role()).into());
        if let Some(label) = node.label() {
            out.insert("label".into(), label.into());
        }
        if let Some(value) = node.value() {
            out.insert("value".into(), value.into());
        }
        if let Some(control) = self.controls.get(&id) {
            out.insert("control".into(), control.clone().into());
        }
        if node.is_selected() == Some(true) {
            out.insert("selected".into(), true.into());
        }
        if let Some(toggled) = node.toggled() {
            out.insert("toggled".into(), (toggled == Toggled::True).into());
        }
        if node.is_disabled() {
            out.insert("disabled".into(), true.into());
        }
        if depth < MAX_DEPTH && !node.children().is_empty() {
            let children: Vec<serde_json::Value> = node
                .children()
                .iter()
                .map(|child| self.outline_node(*child, nodes, depth + 1))
                .filter(|child| !child.is_null())
                .collect();
            out.insert("children".into(), children.into());
        }
        out.into()
    }

    /// The control an assistive-technology request targets, with the value
    /// it carries; `None` for a node that is not a control.
    pub fn action(&self, request: &ActionRequest) -> Option<AccessibilityAction> {
        let control = self.controls.get(&request.target_node)?.clone();
        let value = match &request.data {
            Some(ActionData::Value(value)) => Some(value.to_string()),
            Some(ActionData::NumericValue(value)) => Some(value.to_string()),
            _ => None,
        };
        Some(AccessibilityAction {
            control,
            action: request.action,
            value,
        })
    }
}

/// Builds an ordered, fully parented accessibility tree. Stable string keys
/// are hashed into stable node IDs, so inserting a sibling cannot make the OS
/// perceive every later control as a replacement.
pub struct SnapshotBuilder {
    nodes: Vec<(NodeId, Node)>,
    node_indices: HashMap<NodeId, usize>,
    keys: HashMap<String, NodeId>,
    controls: HashMap<NodeId, String>,
    focus: NodeId,
    scale_factor: f64,
    /// Where controls were laid out, which places their nodes.
    laid_out: HashMap<String, LogicalRect>,
}

impl SnapshotBuilder {
    pub fn new(app_name: &str, bounds: LogicalRect) -> Self {
        let mut root = Node::new(Role::Window);
        root.set_label(app_name);
        root.set_bounds(bounds.accesskit());
        Self {
            nodes: vec![(ROOT_ID, root)],
            node_indices: HashMap::from([(ROOT_ID, 0)]),
            keys: HashMap::from([("root".to_owned(), ROOT_ID)]),
            controls: HashMap::new(),
            focus: ROOT_ID,
            scale_factor: 1.0,
            laid_out: HashMap::new(),
        }
    }

    pub const fn root(&self) -> NodeId {
        ROOT_ID
    }

    pub fn append_workspace_landing(
        &mut self,
        bounds: LogicalRect,
        locale: ui_core::i18n::Locale,
        loading: bool,
        error: Option<&str>,
    ) {
        use ui_core::i18n::TranslationKey as T;
        let center_x = bounds.x + bounds.width * 0.5;
        let center_y = bounds.y + bounds.height * 0.5;
        let group = self.add_container(
            self.root(),
            "workspace.landing",
            Role::Pane,
            locale.original_text(T::WorkspaceOpenTitle),
            bounds,
        );
        if loading {
            self.add(
                group,
                "workspace.landing.loading",
                Role::ProgressIndicator,
                locale.original_text(T::WorkspaceOpenTitle),
                None,
                LogicalRect::new(center_x - 10.0, center_y - 10.0, 20.0, 20.0),
                NodeState::default(),
                &[],
                None,
            );
            return;
        }
        self.add(
            group,
            "workspace.landing.title",
            Role::Heading,
            locale.original_text(T::WorkspaceOpenTitle),
            None,
            LogicalRect::new(center_x - 192.0, center_y - 24.0, 384.0, 24.0),
            NodeState::default(),
            &[],
            None,
        );
        self.add(
            group,
            "workspace.landing.description",
            Role::Label,
            locale.original_text(T::WorkspaceOpenDescription),
            None,
            LogicalRect::new(center_x - 192.0, center_y + 24.0, 384.0, 24.0),
            NodeState::default(),
            &[],
            None,
        );
        self.add_button(
            group,
            "workspace.landing.open",
            locale.original_text(T::WorkspaceOpenFolder),
            LogicalRect::new(center_x - 192.0, center_y + 64.0, 384.0, 40.0),
            "workspace.open-folder",
            NodeState::default(),
        );
        if let Some(error) = error {
            self.add(
                group,
                "workspace.landing.error",
                Role::Status,
                error,
                None,
                LogicalRect::new(center_x - 192.0, center_y + 112.0, 384.0, 44.0),
                NodeState {
                    live: Some(Live::Assertive),
                    ..Default::default()
                },
                &[],
                None,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &mut self,
        parent: NodeId,
        key: impl Into<String>,
        role: Role,
        label: impl Into<String>,
        value: Option<String>,
        bounds: LogicalRect,
        state: NodeState,
        actions: &[Action],
        control: Option<String>,
    ) -> NodeId {
        assert!(
            self.node_indices.contains_key(&parent),
            "accessibility parent must already exist"
        );
        let key = key.into();
        assert!(
            !self.keys.contains_key(&key),
            "duplicate accessibility key: {key}"
        );
        let id = stable_node_id(&key);
        assert!(
            !self.node_indices.contains_key(&id),
            "accessibility node-id collision for key: {key}"
        );

        let mut node = Node::new(role);
        let label = label.into();
        if !label.is_empty() {
            node.set_label(label);
        }
        if let Some(value) = value {
            node.set_value(value);
        }
        let bounds = self
            .laid_out
            .get(&key)
            .or_else(|| {
                control
                    .as_ref()
                    .and_then(|control| self.laid_out.get(control))
            })
            .copied()
            .unwrap_or(bounds);
        node.set_bounds(bounds.accesskit());
        if state.selected {
            node.set_selected(true);
        }
        if state.disabled {
            node.set_disabled();
        }
        if state.busy {
            node.set_busy();
        }
        if state.modal {
            node.set_modal();
        }
        if state.expanded == Some(true) {
            node.set_expanded(true);
        }
        if let Some(toggled) = state.toggled {
            node.set_toggled(Toggled::from(toggled));
        }
        if let Some(live) = state.live {
            node.set_live(live);
        }
        for action in actions {
            node.add_action(*action);
        }

        self.nodes[self.node_indices[&parent]].1.push_child(id);
        self.node_indices.insert(id, self.nodes.len());
        self.keys.insert(key, id);
        if let Some(control) = control {
            self.controls.insert(id, control);
        }
        self.nodes.push((id, node));
        id
    }

    pub fn add_container(
        &mut self,
        parent: NodeId,
        key: impl Into<String>,
        role: Role,
        label: impl Into<String>,
        bounds: LogicalRect,
    ) -> NodeId {
        self.add(
            parent,
            key,
            role,
            label,
            None,
            bounds,
            NodeState::default(),
            &[],
            None,
        )
    }

    pub fn add_modal_container(
        &mut self,
        parent: NodeId,
        key: impl Into<String>,
        role: Role,
        label: impl Into<String>,
        bounds: LogicalRect,
    ) -> NodeId {
        self.add(
            parent,
            key,
            role,
            label,
            None,
            bounds,
            NodeState {
                modal: true,
                ..NodeState::default()
            },
            &[],
            None,
        )
    }

    pub fn add_button(
        &mut self,
        parent: NodeId,
        key: impl Into<String>,
        label: impl Into<String>,
        bounds: LogicalRect,
        control: impl Into<String>,
        state: NodeState,
    ) -> NodeId {
        self.add(
            parent,
            key,
            Role::Button,
            label,
            None,
            bounds,
            state,
            &[Action::Click, Action::Focus],
            Some(control.into()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_toggle(
        &mut self,
        parent: NodeId,
        key: impl Into<String>,
        label: impl Into<String>,
        bounds: LogicalRect,
        control: impl Into<String>,
        checked: bool,
        disabled: bool,
    ) -> NodeId {
        self.add(
            parent,
            key,
            Role::Switch,
            label,
            None,
            bounds,
            NodeState {
                disabled,
                toggled: Some(checked),
                ..NodeState::default()
            },
            &[Action::Click, Action::Focus],
            Some(control.into()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_radio_button(
        &mut self,
        parent: NodeId,
        key: impl Into<String>,
        label: impl Into<String>,
        bounds: LogicalRect,
        control: impl Into<String>,
        checked: bool,
        disabled: bool,
    ) -> NodeId {
        self.add(
            parent,
            key,
            Role::RadioButton,
            label,
            None,
            bounds,
            NodeState {
                disabled,
                toggled: Some(checked),
                ..NodeState::default()
            },
            &[Action::Click, Action::Focus],
            Some(control.into()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_text_input(
        &mut self,
        parent: NodeId,
        key: impl Into<String>,
        label: impl Into<String>,
        value: impl Into<String>,
        multiline: bool,
        bounds: LogicalRect,
        control: impl Into<String>,
        disabled: bool,
    ) -> NodeId {
        self.add(
            parent,
            key,
            if multiline {
                Role::MultilineTextInput
            } else {
                Role::TextInput
            },
            label,
            Some(value.into()),
            bounds,
            NodeState {
                disabled,
                ..NodeState::default()
            },
            &[Action::Focus, Action::SetValue],
            Some(control.into()),
        )
    }

    /// Publish a write-only secret field without copying its current value
    /// into the platform accessibility tree.
    pub fn add_password_input(
        &mut self,
        parent: NodeId,
        key: impl Into<String>,
        label: impl Into<String>,
        bounds: LogicalRect,
        control: impl Into<String>,
        disabled: bool,
    ) -> NodeId {
        self.add(
            parent,
            key,
            Role::PasswordInput,
            label,
            // AccessKit's macOS adapter only advertises AXValue as writable
            // when a value property exists. Publish a constant empty value so
            // SetValue works while the real secret never enters the tree.
            Some(String::new()),
            bounds,
            NodeState {
                disabled,
                ..NodeState::default()
            },
            &[Action::Focus, Action::SetValue],
            Some(control.into()),
        )
    }

    pub fn set_focus(&mut self, key: &str) {
        if let Some(id) = self.keys.get(key).copied() {
            self.focus = id;
        }
    }

    pub fn set_fallback_focus_control(&mut self, control: Option<&str>) {
        if self.focus != ROOT_ID {
            return;
        }
        if let Some((id, _)) = control.and_then(|control| {
            self.controls
                .iter()
                .find(|(_, candidate)| candidate.as_str() == control)
        }) {
            self.focus = *id;
        }
    }

    pub fn set_default_focus(&mut self, key: &str) {
        if self.focus == ROOT_ID {
            self.set_focus(key);
        }
    }

    /// Native adapters consume physical pixels; layout measurements are logical.
    /// Places each node whose key or control is in `laid_out` at the bounds
    /// given there, whatever bounds the caller computes for it.
    pub fn with_laid_out(mut self, laid_out: HashMap<String, LogicalRect>) -> Self {
        self.laid_out = laid_out;
        self
    }

    pub fn with_scale_factor(mut self, scale_factor: f64) -> Self {
        if scale_factor.is_finite() && scale_factor > 0.0 {
            self.scale_factor = scale_factor;
        }
        self
    }

    pub fn finish(mut self) -> AccessibilitySnapshot {
        for (_, node) in &mut self.nodes {
            if let Some(bounds) = node.bounds() {
                node.set_bounds(Rect::new(
                    bounds.x0 * self.scale_factor,
                    bounds.y0 * self.scale_factor,
                    bounds.x1 * self.scale_factor,
                    bounds.y1 * self.scale_factor,
                ));
            }
        }

        let tree = Tree {
            root: ROOT_ID,
            toolkit_name: Some("GPUI + AccessKit".into()),
            toolkit_version: crate::product::recorded_version().map(Into::into),
        };
        AccessibilitySnapshot {
            update: TreeUpdate {
                nodes: self.nodes,
                tree: Some(tree),
                tree_id: TreeId::ROOT,
                focus: self.focus,
            },
            controls: self.controls,
            keys: self.keys,
        }
    }
}

fn stable_node_id(key: &str) -> NodeId {
    // 64-bit FNV-1a with the top bit reserved for application nodes. Root is
    // fixed at 1, so no user key can alias it.
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    NodeId((hash | (1 << 63)).max(2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn workspace_launch_exposes_the_visible_open_folder_action() {
        let mut tree = SnapshotBuilder::new("Chro", LogicalRect::new(0.0, 0.0, 1100.0, 720.0));
        tree.append_workspace_landing(
            LogicalRect::new(280.0, 32.0, 820.0, 688.0),
            ui_core::i18n::Locale::En,
            false,
            None,
        );
        let snapshot = tree.finish();
        assert!(snapshot
            .controls
            .values()
            .any(|control| control == "workspace.open-folder"));
        assert!(snapshot
            .update
            .nodes
            .iter()
            .any(|(_, node)| node.role() == Role::Button && node.label() == Some("Open folder")));
        assert!(!snapshot
            .update
            .nodes
            .iter()
            .any(|(_, node)| node.role() == Role::Tab));
    }

    #[test]
    fn the_outline_nests_roles_labels_and_controls() {
        let mut tree = SnapshotBuilder::new("Chro", LogicalRect::new(0.0, 0.0, 100.0, 80.0));
        let root = tree.root();
        tree.add_button(
            root,
            "button:send",
            "Send",
            LogicalRect::new(0.0, 0.0, 10.0, 10.0),
            "composer.send",
            NodeState {
                disabled: true,
                ..NodeState::default()
            },
        );
        let outline = tree.finish().outline();
        assert_eq!(outline["role"], "Window");
        assert_eq!(outline["label"], "Chro");
        let send = &outline["children"][0];
        assert_eq!(send["role"], "Button");
        assert_eq!(send["label"], "Send");
        assert_eq!(send["control"], "composer.send");
        assert_eq!(send["disabled"], true);
    }

    #[test]
    fn stable_keys_survive_sibling_insertions() {
        let mut first = SnapshotBuilder::new("Chro", LogicalRect::new(0.0, 0.0, 100.0, 80.0));
        let root = first.root();
        let a = first.add_button(
            root,
            "button:a",
            "A",
            LogicalRect::new(0.0, 0.0, 10.0, 10.0),
            "a",
            NodeState::default(),
        );
        let b = first.add_button(
            root,
            "button:b",
            "B",
            LogicalRect::new(10.0, 0.0, 10.0, 10.0),
            "b",
            NodeState::default(),
        );

        let mut second = SnapshotBuilder::new("Chro", LogicalRect::new(0.0, 0.0, 100.0, 80.0));
        let root = second.root();
        second.add_button(
            root,
            "button:inserted",
            "Inserted",
            LogicalRect::new(0.0, 0.0, 10.0, 10.0),
            "inserted",
            NodeState::default(),
        );
        assert_eq!(
            a,
            second.add_button(
                root,
                "button:a",
                "A",
                LogicalRect::new(10.0, 0.0, 10.0, 10.0),
                "a",
                NodeState::default(),
            )
        );
        assert_eq!(
            b,
            second.add_button(
                root,
                "button:b",
                "B",
                LogicalRect::new(20.0, 0.0, 10.0, 10.0),
                "b",
                NodeState::default(),
            )
        );
    }

    #[test]
    fn native_bounds_use_device_pixels_at_retina_scale() {
        let mut builder = SnapshotBuilder::new("Chro", LogicalRect::new(0.0, 0.0, 100.0, 80.0))
            .with_scale_factor(2.0);
        let root = builder.root();
        builder.add_button(
            root,
            "approval-finish",
            "Finish",
            LogicalRect::new(20.0, 30.0, 40.0, 10.0),
            "approval-finish",
            NodeState::default(),
        );
        let snapshot = builder.finish();
        let node = snapshot
            .update()
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Finish"))
            .unwrap();
        assert_eq!(node.1.bounds(), Some(Rect::new(40.0, 60.0, 120.0, 80.0)));
        assert_eq!(
            snapshot.update().nodes[0].1.bounds(),
            Some(Rect::new(0.0, 0.0, 200.0, 160.0))
        );
    }

    #[test]
    fn snapshot_is_a_complete_named_actionable_tree() {
        let mut builder = SnapshotBuilder::new("Chro", LogicalRect::new(0.0, 0.0, 1100.0, 720.0));
        let root = builder.root();
        let toolbar = builder.add_container(
            root,
            "toolbar",
            Role::Toolbar,
            "Workspace controls",
            LogicalRect::new(0.0, 0.0, 1100.0, 44.0),
        );
        let button = builder.add_button(
            toolbar,
            "toolbar:new",
            "New conversation",
            LogicalRect::new(8.0, 8.0, 28.0, 28.0),
            "new-session",
            NodeState::default(),
        );
        let snapshot = builder.finish();
        let update = snapshot.update();
        assert_eq!(update.tree.as_ref().unwrap().root, ROOT_ID);
        assert_eq!(update.focus, ROOT_ID);
        assert!(update.nodes.iter().any(|(id, node)| {
            *id == button
                && node.label() == Some("New conversation")
                && node.supports_action(Action::Click)
                && node.supports_action(Action::Focus)
        }));
        assert_eq!(snapshot.controls[&button], "new-session");
        let ids = update
            .nodes
            .iter()
            .map(|(id, _)| *id)
            .collect::<HashSet<_>>();
        assert_eq!(ids.len(), update.nodes.len());
        for (_, node) in &update.nodes {
            assert!(node.children().iter().all(|child| ids.contains(child)));
        }
    }

    #[test]
    fn native_install_actions_expose_busy_and_disabled_state() {
        let mut builder = SnapshotBuilder::new("Chro", LogicalRect::new(0.0, 0.0, 100.0, 80.0));
        let root = builder.root();
        let install = builder.add_button(
            root,
            "install",
            "Install",
            LogicalRect::new(0.0, 0.0, 80.0, 24.0),
            "agent-skill.install",
            NodeState {
                busy: true,
                disabled: true,
                ..NodeState::default()
            },
        );
        let snapshot = builder.finish();
        let node = snapshot
            .update()
            .nodes
            .iter()
            .find_map(|(id, node)| (*id == install).then_some(node))
            .unwrap();
        assert!(node.is_busy());
        assert!(node.is_disabled());
        assert!(node.supports_action(Action::Click));
    }

    #[test]
    fn switches_and_radio_buttons_publish_native_checked_state() {
        let mut builder = SnapshotBuilder::new("Chro", LogicalRect::new(0.0, 0.0, 100.0, 80.0));
        let root = builder.root();
        let switch = builder.add_toggle(
            root,
            "switch",
            "Show hidden files",
            LogicalRect::new(0.0, 0.0, 40.0, 20.0),
            "settings.hidden",
            true,
            false,
        );
        let radio = builder.add_radio_button(
            root,
            "radio",
            "English",
            LogicalRect::new(0.0, 24.0, 40.0, 20.0),
            "settings.language:en",
            false,
            true,
        );
        let snapshot = builder.finish();
        let switch_node = snapshot
            .update()
            .nodes
            .iter()
            .find_map(|(id, node)| (*id == switch).then_some(node))
            .unwrap();
        assert_eq!(switch_node.role(), Role::Switch);
        assert_eq!(switch_node.toggled(), Some(Toggled::True));
        assert!(switch_node.supports_action(Action::Click));
        let radio_node = snapshot
            .update()
            .nodes
            .iter()
            .find_map(|(id, node)| (*id == radio).then_some(node))
            .unwrap();
        assert_eq!(radio_node.role(), Role::RadioButton);
        assert_eq!(radio_node.toggled(), Some(Toggled::False));
        assert!(radio_node.is_disabled());
    }

    #[test]
    fn modal_dialogs_and_default_focus_are_published_without_overriding_real_focus() {
        let mut builder = SnapshotBuilder::new("Chro", LogicalRect::new(0.0, 0.0, 100.0, 80.0));
        let root = builder.root();
        let dialog = builder.add_modal_container(
            root,
            "dialog",
            Role::Dialog,
            "Setup",
            LogicalRect::new(10.0, 10.0, 80.0, 60.0),
        );
        let close = builder.add_button(
            dialog,
            "dialog.close",
            "Close",
            LogicalRect::new(70.0, 12.0, 18.0, 18.0),
            "dialog.close",
            NodeState::default(),
        );
        builder.set_default_focus("dialog.close");
        builder.set_default_focus("dialog");
        let snapshot = builder.finish();
        let dialog_node = snapshot
            .update()
            .nodes
            .iter()
            .find_map(|(id, node)| (*id == dialog).then_some(node))
            .unwrap();
        assert!(dialog_node.is_modal());
        assert_eq!(snapshot.update().focus, close);
    }

    #[test]
    fn password_inputs_are_write_only_in_the_native_tree() {
        let mut builder = SnapshotBuilder::new("Chro", LogicalRect::new(0.0, 0.0, 100.0, 80.0));
        let root = builder.root();
        let password = builder.add_password_input(
            root,
            "api-key",
            "API key",
            LogicalRect::new(0.0, 0.0, 80.0, 24.0),
            "settings.api-key",
            false,
        );
        let snapshot = builder.finish();
        let node = snapshot
            .update()
            .nodes
            .iter()
            .find_map(|(id, node)| (*id == password).then_some(node))
            .unwrap();
        assert_eq!(node.role(), Role::PasswordInput);
        assert_eq!(node.value(), Some(""));
        assert!(node.supports_action(Action::Focus));
        assert!(node.supports_action(Action::SetValue));
    }

    #[test]
    #[should_panic(expected = "duplicate accessibility key")]
    fn duplicate_keys_are_rejected() {
        let mut builder = SnapshotBuilder::new("Chro", LogicalRect::new(0.0, 0.0, 100.0, 80.0));
        let root = builder.root();
        builder.add_container(
            root,
            "same",
            Role::Group,
            "A",
            LogicalRect::new(0.0, 0.0, 10.0, 10.0),
        );
        builder.add_container(
            root,
            "same",
            Role::Group,
            "B",
            LogicalRect::new(10.0, 0.0, 10.0, 10.0),
        );
    }

    #[test]
    fn native_action_requests_are_routed_without_losing_values() {
        let mut builder = SnapshotBuilder::new("Chro", LogicalRect::new(0.0, 0.0, 100.0, 80.0));
        let root = builder.root();
        let input = builder.add_text_input(
            root,
            "composer",
            "Message",
            "before",
            true,
            LogicalRect::new(0.0, 0.0, 80.0, 40.0),
            "composer.input:1",
            false,
        );
        let snapshot = builder.finish();
        let event = snapshot
            .action(&ActionRequest {
                action: Action::SetValue,
                target_tree: TreeId::ROOT,
                target_node: input,
                data: Some(ActionData::Value("after".into())),
            })
            .unwrap();
        assert_eq!(
            event,
            AccessibilityAction {
                control: "composer.input:1".into(),
                action: Action::SetValue,
                value: Some("after".into()),
            }
        );
    }
}
