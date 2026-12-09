//! Page-wide Select All for static native workspace text.
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, HighlightStyle,
    InspectorElementId, LayoutId, Pixels, SharedString, StyledText, Window,
};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Default)]
pub struct DocumentSelection {
    selected: bool,
    text: Vec<String>,
    parts: Vec<DocumentPart>,
}

enum DocumentPart {
    Text(usize),
    Region(SharedDocumentSelection),
}

impl DocumentSelection {
    pub fn begin_frame(&mut self) {
        self.text.clear();
        self.parts.clear();
    }
    pub fn select_all(&mut self) -> bool {
        self.set_selected(!self.all_text().is_empty());
        self.selected
    }
    pub fn clear(&mut self) -> bool {
        let previous = self.selected;
        self.set_selected(false);
        previous
    }
    pub fn selected_text(&self) -> Option<String> {
        self.selected.then(|| self.all_text().join("\n"))
    }
    fn set_selected(&mut self, selected: bool) {
        self.selected = selected;
        for part in &self.parts {
            if let DocumentPart::Region(region) = part {
                region.borrow_mut().set_selected(selected);
            }
        }
    }
    fn all_text(&self) -> Vec<String> {
        if self.parts.is_empty() {
            return self.text.clone();
        }
        self.parts
            .iter()
            .flat_map(|part| match part {
                DocumentPart::Text(index) => vec![self.text[*index].clone()],
                DocumentPart::Region(region) => region.borrow().all_text(),
            })
            .collect()
    }
    fn push_text(&mut self, text: String) {
        self.parts.push(DocumentPart::Text(self.text.len()));
        self.text.push(text);
    }
}

pub type SharedDocumentSelection = Rc<RefCell<DocumentSelection>>;
thread_local! { static CURRENT: RefCell<Option<SharedDocumentSelection>> = const { RefCell::new(None) }; }

pub struct DocumentScope(Option<SharedDocumentSelection>);
impl DocumentScope {
    pub fn current() -> Option<SharedDocumentSelection> {
        CURRENT.with(|current| current.borrow().clone())
    }
    pub fn enter(document: SharedDocumentSelection) -> Self {
        Self(CURRENT.with(|current| current.replace(Some(document))))
    }
}

/// Keep document metadata alongside a cached view's retained pixels. The
/// wrapper is painted by its parent even when the inner view reuses its scene.
pub fn region(document: SharedDocumentSelection, element: AnyElement) -> AnyElement {
    let Some(parent) = DocumentScope::current() else {
        return element;
    };
    if Rc::ptr_eq(&parent, &document) {
        return element;
    }
    document.borrow_mut().set_selected(parent.borrow().selected);
    DocumentRegion {
        parent,
        document,
        element,
    }
    .into_any_element()
}

struct DocumentRegion {
    parent: SharedDocumentSelection,
    document: SharedDocumentSelection,
    element: AnyElement,
}
impl Element for DocumentRegion {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.element.request_layout(window, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element.prepaint(window, cx);
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if bounds.intersects(&window.content_mask().bounds) {
            self.parent
                .borrow_mut()
                .parts
                .push(DocumentPart::Region(self.document.clone()));
        }
        self.element.paint(window, cx);
    }
}
impl Drop for DocumentScope {
    fn drop(&mut self) {
        CURRENT.with(|current| current.replace(self.0.take()));
    }
}

/// Wrap only text leaves. Other element types retain their layout and event handling.
pub trait DocumentParent: ParentElement + Sized {
    fn document_child<E: IntoElement + 'static>(self, child: E) -> Self {
        let value = &child as &dyn std::any::Any;
        let text = value
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| {
                value
                    .downcast_ref::<SharedString>()
                    .map(ToString::to_string)
            })
            .or_else(|| {
                value
                    .downcast_ref::<&'static str>()
                    .map(|text| (*text).to_string())
            });
        let document = CURRENT.with(|current| current.borrow().clone());
        if let (Some(text), Some(document)) = (text, document) {
            if !text.is_empty() {
                return self.child(DocumentText {
                    text: text.into(),
                    document,
                    highlights: Vec::new(),
                });
            }
        }
        self.child(child)
    }
}
impl<E: ParentElement> DocumentParent for E {}

pub fn highlighted_text(
    text: &str,
    highlights: Vec<(std::ops::Range<usize>, HighlightStyle)>,
) -> AnyElement {
    let document = CURRENT.with(|current| current.borrow().clone());
    match document {
        Some(document) => DocumentText {
            text: text.to_string().into(),
            document,
            highlights,
        }
        .into_any_element(),
        None => StyledText::new(text.to_string())
            .with_highlights(highlights)
            .into_any_element(),
    }
}

struct DocumentText {
    text: SharedString,
    document: SharedDocumentSelection,
    highlights: Vec<(std::ops::Range<usize>, HighlightStyle)>,
}
impl Element for DocumentText {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        let mut text = StyledText::new(self.text.clone());
        if self.document.borrow().selected {
            text = text.with_highlights([(
                0..self.text.len(),
                gpui::HighlightStyle {
                    background_color: Some(crate::palette::primary_alpha(0.25).into()),
                    ..Default::default()
                },
            )]);
        } else if !self.highlights.is_empty() {
            text = text.with_highlights(self.highlights.clone());
        }
        let mut element = text.into_any_element();
        let layout = element.request_layout(window, cx);
        (layout, element)
    }
    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }
    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        element: &mut AnyElement,
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if bounds.intersects(&window.content_mask().bounds) {
            self.document.borrow_mut().push_text(self.text.to_string());
        }
        element.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_selection_copies_document_order_and_can_be_cleared() {
        let mut document = DocumentSelection::default();
        assert!(!document.select_all());
        document.text = vec!["Projects".into(), "Workspace".into(), "Settings".into()];
        assert!(document.select_all());
        assert_eq!(
            document.selected_text().as_deref(),
            Some("Projects\nWorkspace\nSettings")
        );
        assert!(document.clear());
        assert_eq!(document.selected_text(), None);
    }
    #[test]
    fn regional_snapshots_keep_visible_document_order_and_selection_state() {
        let child = Rc::new(RefCell::new(DocumentSelection::default()));
        child.borrow_mut().push_text("sidebar".into());
        let mut parent = DocumentSelection::default();
        parent.push_text("title".into());
        parent.parts.push(DocumentPart::Region(child.clone()));
        parent.push_text("footer".into());
        assert!(parent.select_all());
        assert_eq!(
            parent.selected_text().as_deref(),
            Some("title\nsidebar\nfooter")
        );
        parent.begin_frame();
        parent.parts.push(DocumentPart::Region(child.clone()));
        assert_eq!(
            parent.selected_text().as_deref(),
            Some("sidebar"),
            "cached regional metadata survives a new parent frame"
        );
        child.borrow_mut().begin_frame();
        child.borrow_mut().push_text("updated".into());
        assert_eq!(parent.selected_text().as_deref(), Some("updated"));
        assert!(parent.clear());
        assert!(!child.borrow().selected);
    }

    #[test]
    fn painting_a_new_frame_replaces_the_page_text_and_retains_selection() {
        let mut document = DocumentSelection {
            selected: true,
            text: vec!["old".into()],
            parts: Vec::new(),
        };
        document.begin_frame();
        document.text.push("new".into());
        assert_eq!(document.selected_text().as_deref(), Some("new"));
    }
}
