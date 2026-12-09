//! Accessibility nodes declared where their controls render.
//!
//! A view wraps a control in [`PaintedNodes::node`] with the node's role,
//! label, state and what activating it does. The wrapper records the bounds
//! the control is laid out at while the frame is prepainted, so the published
//! node sits exactly where the control is painted, scrolled lists and resized
//! docks included. Nodes belong to the innermost [`PaintedNodes::scope`]
//! around them; a scope that prepaints again replaces its nodes, so a control
//! that stopped rendering leaves the tree with it. A view that is not
//! prepainted (a cached view replaying its last frame) keeps its nodes, which
//! still describe what it shows.
//!
//! A node the tree builds from state elsewhere can still take its position
//! from layout: [`PaintedNodes::laid_out`] records an element's bounds under
//! the node's control, and the tree places that node there.

use std::cell::RefCell;
use std::rc::Rc;

use accesskit::{Action, Role};
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, Window,
};

use super::super::ChroShell;
use crate::accessibility::{LogicalRect, NodeState};

/// What activating a node does: a press, or the focus request that moves
/// keyboard input into a text field.
pub(crate) type Activation = Rc<dyn Fn(&mut ChroShell, &mut Window, &mut gpui::Context<ChroShell>)>;
/// What runs after a scope's prepaint changed what it publishes.
pub(crate) type OnChange = Rc<dyn Fn(&mut App)>;
/// What setting a text field's value does.
pub(crate) type SetValue =
    Rc<dyn Fn(&mut ChroShell, String, &mut Window, &mut gpui::Context<ChroShell>)>;

/// One declared node, without its bounds.
#[derive(Clone)]
pub(crate) struct PaintedNode {
    role: Role,
    label: String,
    value: Option<String>,
    state: NodeState,
    focused: bool,
    activate: Option<Activation>,
    set_value: Option<SetValue>,
}

impl PaintedNode {
    /// A control that does something when pressed.
    pub(crate) fn button(
        label: impl Into<String>,
        activate: impl Fn(&mut ChroShell, &mut Window, &mut gpui::Context<ChroShell>) + 'static,
    ) -> Self {
        Self::pressable(Role::Button, label, activate)
    }

    /// A node of `role` that does something when pressed: a list or tree row.
    pub(crate) fn pressable(
        role: Role,
        label: impl Into<String>,
        activate: impl Fn(&mut ChroShell, &mut Window, &mut gpui::Context<ChroShell>) + 'static,
    ) -> Self {
        Self {
            role,
            label: label.into(),
            value: None,
            state: NodeState::default(),
            focused: false,
            activate: Some(Rc::new(activate)),
            set_value: None,
        }
    }

    /// Content of `role` named `label` and reading `value`, which does
    /// nothing when pressed: a transcript row.
    pub(crate) fn content(role: Role, label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            role,
            label: label.into(),
            value: Some(value.into()),
            state: NodeState::default(),
            focused: false,
            activate: None,
            set_value: None,
        }
    }

    /// Text that names something and does nothing when pressed.
    pub(crate) fn text(label: impl Into<String>) -> Self {
        Self {
            role: Role::Label,
            label: label.into(),
            value: None,
            state: NodeState::default(),
            focused: false,
            activate: None,
            set_value: None,
        }
    }

    /// A text field holding `value`; `focus` moves keyboard input into it and
    /// `set_value` replaces its text.
    pub(crate) fn text_input(
        label: impl Into<String>,
        value: impl Into<String>,
        focus: impl Fn(&mut ChroShell, &mut Window, &mut gpui::Context<ChroShell>) + 'static,
        set_value: impl Fn(&mut ChroShell, String, &mut Window, &mut gpui::Context<ChroShell>) + 'static,
    ) -> Self {
        Self {
            role: Role::MultilineTextInput,
            label: label.into(),
            value: Some(value.into()),
            state: NodeState::default(),
            focused: false,
            activate: Some(Rc::new(focus)),
            set_value: Some(Rc::new(set_value)),
        }
    }

    pub(crate) fn state(mut self, state: NodeState) -> Self {
        self.state = state;
        self
    }

    /// Whether the control holds keyboard focus.
    pub(crate) fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    /// The label and value the node publishes.
    #[cfg(test)]
    pub(crate) fn published_for_test(&self) -> (&str, Option<&str>) {
        (&self.label, self.value.as_deref())
    }

    fn actions(&self) -> &'static [Action] {
        if self.set_value.is_some() {
            &[Action::Focus, Action::SetValue]
        } else if self.activate.is_none() {
            &[]
        } else if self.state.disabled {
            &[Action::Focus]
        } else {
            &[Action::Click, Action::Focus]
        }
    }

    /// What publishing the node depends on, to tell whether a scope changed.
    fn published(&self) -> (Role, &str, Option<&str>, NodeState, bool) {
        (
            self.role,
            &self.label,
            self.value.as_deref(),
            self.state,
            self.focused,
        )
    }
}

struct Recorded {
    key: String,
    scope: String,
    node: PaintedNode,
    bounds: Bounds<Pixels>,
}

#[derive(Default)]
struct State {
    nodes: Vec<Recorded>,
    /// Laid-out bounds by the control of the node that shows them.
    laid_out: std::collections::HashMap<String, LogicalRect>,
    /// The scopes being prepainted, innermost last.
    open: Vec<String>,
    /// What each open scope published before it began prepainting again.
    before: Vec<Vec<(String, Bounds<Pixels>, PublishedKey)>>,
    /// Counts changes to what the scopes publish.
    revision: u64,
}

type PublishedKey = (Role, String, Option<String>, NodeState, bool);

fn published_key(node: &PaintedNode) -> PublishedKey {
    let (role, label, value, state, focused) = node.published();
    (
        role,
        label.to_owned(),
        value.map(str::to_owned),
        state,
        focused,
    )
}

impl State {
    fn scope_contents(&self, scope: &str) -> Vec<(String, Bounds<Pixels>, PublishedKey)> {
        self.nodes
            .iter()
            .filter(|recorded| recorded.scope == scope)
            .map(|recorded| {
                (
                    recorded.key.clone(),
                    recorded.bounds,
                    published_key(&recorded.node),
                )
            })
            .collect()
    }
}

/// A window's declared nodes. Clones share them.
#[derive(Clone, Default)]
pub(crate) struct PaintedNodes(Rc<RefCell<State>>);

impl PaintedNodes {
    /// `element`, published as `node` under `key` at the bounds it is laid
    /// out at. `key` is unique in the window.
    pub(crate) fn node(
        &self,
        key: impl Into<String>,
        node: PaintedNode,
        element: impl IntoElement,
    ) -> AnyElement {
        Painted {
            nodes: self.clone(),
            kind: Kind::Node(key.into(), node),
            child: element.into_any_element(),
            on_change: None,
        }
        .into_any_element()
    }

    /// `element`, whose declared nodes form the scope `scope`; `on_change`
    /// runs after a prepaint that changed what the scope publishes.
    pub(crate) fn scope(
        &self,
        scope: impl Into<String>,
        element: impl IntoElement,
        on_change: OnChange,
    ) -> AnyElement {
        Painted {
            nodes: self.clone(),
            kind: Kind::Scope(scope.into()),
            child: element.into_any_element(),
            on_change: Some(on_change),
        }
        .into_any_element()
    }

    /// `element`, whose laid-out bounds place the nodes with `controls`.
    pub(crate) fn laid_out(&self, controls: Vec<String>, element: impl IntoElement) -> AnyElement {
        Painted {
            nodes: self.clone(),
            kind: Kind::Bounds(controls),
            child: element.into_any_element(),
            on_change: None,
        }
        .into_any_element()
    }

    /// Where each recorded control was laid out last.
    pub(crate) fn laid_out_bounds(&self) -> std::collections::HashMap<String, LogicalRect> {
        self.0.borrow().laid_out.clone()
    }

    /// Counts changes to what the scopes publish.
    pub(crate) fn revision(&self) -> u64 {
        self.0.borrow().revision
    }

    /// The nodes of `scope` in paint order, with their keys and bounds.
    pub(crate) fn in_scope(&self, scope: &str) -> Vec<(String, PaintedNode, LogicalRect)> {
        self.0
            .borrow()
            .nodes
            .iter()
            .filter(|recorded| recorded.scope == scope)
            .map(|recorded| {
                (
                    recorded.key.clone(),
                    recorded.node.clone(),
                    logical_rect(recorded.bounds),
                )
            })
            .collect()
    }

    fn find(&self, key: &str) -> Option<PaintedNode> {
        self.0
            .borrow()
            .nodes
            .iter()
            .find(|recorded| recorded.key == key)
            .map(|recorded| recorded.node.clone())
    }

    fn begin_scope(&self, scope: &str) {
        let mut state = self.0.borrow_mut();
        let before = state.scope_contents(scope);
        state.nodes.retain(|recorded| recorded.scope != scope);
        state.open.push(scope.to_owned());
        state.before.push(before);
    }

    /// Ends the innermost scope; whether what it publishes changed.
    fn end_scope(&self, scope: &str) -> bool {
        let mut state = self.0.borrow_mut();
        state.open.pop();
        let before = state.before.pop().unwrap_or_default();
        let changed = state.scope_contents(scope) != before;
        if changed {
            state.revision += 1;
        }
        changed
    }

    fn record_bounds(&self, controls: &[String], bounds: Bounds<Pixels>) {
        let rect = logical_rect(bounds);
        let mut state = self.0.borrow_mut();
        let mut changed = false;
        for control in controls {
            if state.laid_out.get(control) != Some(&rect) {
                state.laid_out.insert(control.clone(), rect);
                changed = true;
            }
        }
        if changed {
            state.revision += 1;
        }
    }

    fn record(&self, key: &str, node: &PaintedNode, bounds: Bounds<Pixels>) {
        let mut state = self.0.borrow_mut();
        let scope = state.open.last().cloned().unwrap_or_default();
        // A frame can prepaint an element twice (a measuring pass first).
        state.nodes.retain(|recorded| recorded.key != key);
        state.nodes.push(Recorded {
            key: key.to_owned(),
            scope,
            node: node.clone(),
            bounds,
        });
    }
}

fn logical_rect(bounds: Bounds<Pixels>) -> LogicalRect {
    LogicalRect::new(
        f64::from(f32::from(bounds.origin.x)),
        f64::from(f32::from(bounds.origin.y)),
        f64::from(f32::from(bounds.size.width)),
        f64::from(f32::from(bounds.size.height)),
    )
}

thread_local! {
    /// The recorder views built outside the shell's methods record into
    /// while the shell builds them (see [`LaidOutScope`]).
    static CURRENT: RefCell<Option<PaintedNodes>> = const { RefCell::new(None) };
}

/// While alive, [`laid_out`] records into `nodes`. Free view functions
/// (onboarding, the Settings pane) build their elements inside one, so they
/// place accessibility nodes without taking the recorder as an argument.
pub(crate) struct LaidOutScope(Option<PaintedNodes>);

impl LaidOutScope {
    pub(crate) fn enter(nodes: &PaintedNodes) -> Self {
        Self(CURRENT.with(|current| current.replace(Some(nodes.clone()))))
    }
}

impl Drop for LaidOutScope {
    fn drop(&mut self) {
        let previous = self.0.take();
        CURRENT.with(|current| *current.borrow_mut() = previous);
    }
}

/// `element`, whose laid-out bounds place the accessibility nodes named by
/// `names` (controls or node keys), when built inside a [`LaidOutScope`];
/// outside one it is `element` as it is.
pub(crate) fn laid_out(names: Vec<String>, element: impl IntoElement) -> AnyElement {
    match CURRENT.with(|current| current.borrow().clone()) {
        Some(nodes) => nodes.laid_out(names, element),
        None => element.into_any_element(),
    }
}

/// The control string a published node routes its actions through.
pub(crate) fn control(key: &str) -> String {
    format!("painted:{key}")
}

impl ChroShell {
    /// Appends the nodes of `scope` under `parent`; the focused one takes
    /// the tree's focus.
    pub(super) fn append_painted_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        scope: &str,
    ) {
        for (key, node, bounds) in self.painted_accessibility.in_scope(scope) {
            let actions = node.actions();
            tree.add(
                parent,
                format!("painted.{key}"),
                node.role,
                node.label,
                node.value,
                bounds,
                node.state,
                actions,
                Some(control(&key)),
            );
            if node.focused {
                tree.set_focus(&format!("painted.{key}"));
            }
        }
    }

    /// Performs an assistive action on a declared node; `false` for a control
    /// that is not one.
    pub(super) fn perform_painted_accessibility_action(
        &mut self,
        event: &crate::accessibility::AccessibilityAction,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> bool {
        let Some(key) = event.control.strip_prefix("painted:") else {
            return false;
        };
        let Some(node) = self.painted_accessibility.find(key) else {
            return true;
        };
        match event.action {
            Action::SetValue => {
                if let (Some(set_value), Some(value)) = (node.set_value, event.value.clone()) {
                    set_value(self, value, window, cx);
                }
            }
            // Focus moves keyboard input into a text field; on a control
            // that is pressed it is only remembered.
            Action::Focus => {
                if node.set_value.is_some() {
                    if let Some(activate) = node.activate {
                        activate(self, window, cx);
                    }
                }
                self.accessibility_focus_control = Some(event.control.clone());
                cx.notify();
            }
            Action::Click if !node.state.disabled => {
                if let Some(activate) = node.activate {
                    activate(self, window, cx);
                }
            }
            _ => {}
        }
        true
    }
}

enum Kind {
    Scope(String),
    Node(String, PaintedNode),
    Bounds(Vec<String>),
}

struct Painted {
    nodes: PaintedNodes,
    kind: Kind,
    child: AnyElement,
    on_change: Option<OnChange>,
}

impl ChroShell {
    /// `element` as the accessibility scope `scope`, republishing the tree
    /// when what the scope declares changes.
    pub(crate) fn accessible_scope(
        &self,
        scope: impl Into<String>,
        element: impl IntoElement,
        cx: &gpui::Context<Self>,
    ) -> AnyElement {
        let handle = self.window_handle;
        let shell = cx.entity().downgrade();
        self.painted_accessibility.scope(
            scope,
            element,
            Rc::new(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        shell.publish_accessibility_now(window, cx, "accessibility")
                    });
                });
            }),
        )
    }

    /// `element`, whose laid-out bounds place the tree's nodes for
    /// `controls`.
    pub(crate) fn laid_out_for(
        &self,
        controls: Vec<String>,
        element: impl IntoElement,
    ) -> AnyElement {
        self.painted_accessibility.laid_out(controls, element)
    }

    /// `element` published as `node` under `key`.
    pub(crate) fn accessible(
        &self,
        key: impl Into<String>,
        node: PaintedNode,
        element: impl IntoElement,
    ) -> AnyElement {
        self.painted_accessibility.node(key, node, element)
    }
}

impl Element for Painted {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        match &self.kind {
            Kind::Scope(scope) => {
                self.nodes.begin_scope(scope);
                self.child.prepaint(window, cx);
                if self.nodes.end_scope(scope) {
                    if let Some(on_change) = self.on_change.clone() {
                        cx.defer(move |cx| on_change(cx));
                    }
                }
            }
            Kind::Node(key, node) => {
                self.nodes.record(key, node, bounds);
                self.child.prepaint(window, cx);
            }
            Kind::Bounds(controls) => {
                self.nodes.record_bounds(controls, bounds);
                self.child.prepaint(window, cx);
            }
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _state: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{div, px, ParentElement as _, Render, Styled as _};

    struct Rows {
        nodes: PaintedNodes,
        rows: Vec<&'static str>,
    }

    impl Render for Rows {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let rows = self.rows.iter().map(|row| {
                self.nodes.node(
                    *row,
                    PaintedNode::button(*row, |_, _, _| {}),
                    div().h(px(20.)).w_full(),
                )
            });
            div().pt(px(30.)).size(px(200.)).child(self.nodes.scope(
                "list",
                div().flex().flex_col().children(rows),
                Rc::new(|_| {}),
            ))
        }
    }

    #[gpui::test]
    fn nodes_sit_where_their_controls_are_laid_out_and_leave_with_them(
        cx: &mut gpui::TestAppContext,
    ) {
        let nodes = PaintedNodes::default();
        let window = cx.add_window(|_, _| Rows {
            nodes: nodes.clone(),
            rows: vec!["first", "second"],
        });
        cx.run_until_parked();
        let placed = |nodes: &PaintedNodes| {
            nodes
                .in_scope("list")
                .into_iter()
                .map(|(key, _, rect)| (key, rect))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            placed(&nodes),
            [
                ("first".to_owned(), LogicalRect::new(0., 30., 200., 20.)),
                ("second".to_owned(), LogicalRect::new(0., 50., 200., 20.)),
            ]
        );
        let revision = nodes.revision();
        window
            .update(cx, |rows, _, cx| {
                rows.rows = vec!["second"];
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(
            placed(&nodes),
            [("second".to_owned(), LogicalRect::new(0., 30., 200., 20.))],
            "a row that stopped rendering left the scope, and the next moved up"
        );
        assert!(nodes.revision() > revision, "the change is counted");
    }
}
