use super::super::*;

/// Editor-owned state for structured text formats. CSV and frontmatter
/// resources now share one lifecycle boundary instead of adding parallel maps
/// directly to `ChroShell`.
pub(in crate::shell) struct WorkbookSheet {
    pub name: String,
    pub rows: Arc<Vec<Vec<String>>>,
}

#[derive(Default)]
pub(in crate::shell) struct FileViewState {
    pub(in crate::shell) workbooks: HashMap<FileResourceKey, Result<Vec<WorkbookSheet>, String>>,
    pub(in crate::shell) workbook_loading: HashSet<FileResourceKey>,
    pub(in crate::shell) workbook_sheets: RefCell<HashMap<FileResourceKey, usize>>,
    pub(in crate::shell) media_metadata: HashMap<FileResourceKey, String>,
    pub(in crate::shell) code_scrolls: RefCell<HashMap<FileResourceKey, ScrollHandle>>,
    pub(in crate::shell) image_scrolls: RefCell<HashMap<FileResourceKey, ScrollHandle>>,
    pub(in crate::shell) csv_editors: HashMap<FileResourceKey, FileCsvEditorSession>,
    pub(in crate::shell) csv_list_states: RefCell<HashMap<FileResourceKey, ListState>>,
    pub(in crate::shell) frontmatter_editors:
        HashMap<FileResourceKey, FileFrontmatterEditorSession>,
    pub(in crate::shell) frontmatter_source: HashSet<FileResourceKey>,
    pub(in crate::shell) frontmatter_collapsed: HashSet<FileResourceKey>,
    pub(in crate::shell) frontmatter_adding: HashSet<FileResourceKey>,
    pub(in crate::shell) annotations: HashMap<FileResourceKey, PreviewAnnotationsState>,
}

impl FileViewState {
    /// Forgets everything held for a document no view shows any more.
    pub(in crate::shell) fn release(&mut self, resource: &FileResourceKey) {
        self.workbooks.remove(resource);
        self.workbook_loading.remove(resource);
        self.workbook_sheets.borrow_mut().remove(resource);
        self.media_metadata.remove(resource);
        self.code_scrolls.borrow_mut().remove(resource);
        self.image_scrolls.borrow_mut().remove(resource);
        self.csv_editors.remove(resource);
        self.csv_list_states.borrow_mut().remove(resource);
        self.frontmatter_editors.remove(resource);
        self.frontmatter_source.remove(resource);
        self.frontmatter_collapsed.remove(resource);
        self.frontmatter_adding.remove(resource);
        self.annotations.remove(resource);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::shell) enum AnnotationTarget {
    #[default]
    Automatic,
    NewSession,
    Session(TabId),
}

impl AnnotationTarget {
    pub(in crate::shell) fn resolve(self, available: &[TabId]) -> Option<TabId> {
        match self {
            Self::NewSession => None,
            Self::Session(id) if available.contains(&id) => Some(id),
            _ => available.first().copied(),
        }
    }
}

/// Visible property controls for the prose/source header.
pub(in crate::shell) struct FrontmatterHeaderControls {
    pub(in crate::shell) properties: bool,
    pub(in crate::shell) add: bool,
    pub(in crate::shell) cancel: bool,
    pub(in crate::shell) source_icon: &'static str,
}

impl FrontmatterHeaderControls {
    pub(in crate::shell) fn new(source: bool, expanded: bool, adding: bool) -> Self {
        let properties = !source && expanded;
        Self {
            properties,
            add: properties && !adding,
            cancel: properties && adding,
            source_icon: if source { "layout-list" } else { "code" },
        }
    }
}

/// One annotation pass over an HTML preview. The notes live here, not in the
/// page: the overlay is told which selectors to pin every time it loads, so
/// saving or refreshing the document keeps the pass intact.
#[derive(Default)]
pub(in crate::shell) struct PreviewAnnotationsState {
    pub(in crate::shell) active: bool,
    pub(in crate::shell) notes: Vec<domain_rules::prompt_markup::PageAnnotation>,
    pub(in crate::shell) viewport: Option<domain_rules::prompt_markup::AnnotationViewport>,
    /// Explicit new-session choices survive while existing session tabs remain open.
    pub(in crate::shell) target: AnnotationTarget,
}

impl PreviewAnnotationsState {
    pub(in crate::shell) fn add_note(
        &mut self,
        note: domain_rules::prompt_markup::PageAnnotation,
        viewport: Option<domain_rules::prompt_markup::AnnotationViewport>,
    ) {
        self.notes.push(note);
        if viewport.is_some() {
            self.viewport = viewport;
        }
    }

    pub(in crate::shell) fn take_page(
        &mut self,
        path: &str,
    ) -> Option<domain_rules::prompt_markup::PageAnnotations> {
        if self.notes.is_empty() {
            return None;
        }
        self.active = false;
        Some(domain_rules::prompt_markup::PageAnnotations {
            path: path.to_string(),
            viewport: self.viewport,
            notes: std::mem::take(&mut self.notes),
        })
    }
}

/// Knowledge-view state for `.cbase` panes, including its deterministic
/// document cache and virtualized table state.
#[derive(Default)]
pub(in crate::shell) struct KnowledgeViewState {
    pub(in crate::shell) sessions: HashMap<FileResourceKey, CbasePaneSession>,
    pub(in crate::shell) cache: knowledge_view::CbaseDocumentCache,
    pub(in crate::shell) list_states: RefCell<HashMap<FileResourceKey, ListState>>,
}

impl KnowledgeViewState {
    /// Forgets the pane of a base no view shows any more.
    pub(in crate::shell) fn release(&mut self, resource: &FileResourceKey) {
        self.sessions.remove(resource);
        self.list_states.borrow_mut().remove(resource);
    }
}

#[cfg(test)]
mod annotation_target_tests {
    use super::*;

    #[test]
    fn explicit_new_session_does_not_fall_back_to_an_open_tab() {
        let tab = TabId::new();
        assert_eq!(AnnotationTarget::NewSession.resolve(&[tab]), None);
        assert_eq!(AnnotationTarget::Automatic.resolve(&[tab]), Some(tab));
    }

    #[test]
    fn closed_session_target_falls_back_to_first_open_session() {
        let open = TabId::new();
        assert_eq!(
            AnnotationTarget::Session(TabId::new()).resolve(&[open]),
            Some(open)
        );
        assert_eq!(AnnotationTarget::Session(open).resolve(&[open]), Some(open));
    }
}
