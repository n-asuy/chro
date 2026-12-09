//! Document editing, durability and native Markdown surfaces for the file pane.
//! The native surface owns interactive text state; the host coordinates saves
//! and external reconciliation with the document models exported here.
//!
//! The document, merge, save, conflict and large-file models are portable. The
//! native editor (its engine, parser, layout and GPUI renderer) is compiled
//! only with the default `native-editor` feature.

use std::{ops::Range, sync::Arc};

use indexmap::IndexMap;
use ropey::Rope;
use thiserror::Error;

#[cfg(feature = "native-editor")]
pub mod native;
mod text_merge;

#[cfg(feature = "native-editor")]
pub use native::{EditorPane, EditorPaneKind};
pub use text_merge::merge_text_changes;

pub const LARGE_TEXT_SAFE_MODE_BYTES: u64 = 512 * 1024;
/// Delay between the first unsaved edit and the automatic save.
pub const AUTOSAVE_DELAY_MS: u64 = 2_000;

pub const fn is_large_text_safe_mode(size_in_bytes: Option<u64>) -> bool {
    match size_in_bytes {
        Some(size) => size > LARGE_TEXT_SAFE_MODE_BYTES,
        None => false,
    }
}

/// Viewers that replace the text editor with a parsed view of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StructuredViewer {
    Scene,
    Base,
    Spreadsheet,
}

/// Byte size only stands in for the cost of parsing a whole file up front. A
/// drawing scene's bytes are mostly embedded base64 images, which the canvas
/// decodes as images, so its cost follows the element count and the safe-mode
/// threshold does not apply to it.
pub const fn opens_in_structured_viewer(
    viewer: StructuredViewer,
    size_in_bytes: Option<u64>,
) -> bool {
    matches!(viewer, StructuredViewer::Scene) || !is_large_text_safe_mode(size_in_bytes)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HtmlViewMode {
    #[default]
    Preview,
    Raw,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CodeViewInput {
    pub file_size_bytes: Option<u64>,
    pub is_html: bool,
    pub html_view_mode: HtmlViewMode,
    pub fullscreen_requested: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeViewState {
    pub large_text_safe_mode: bool,
    pub show_html_preview: bool,
    pub show_html_toolbar: bool,
    pub show_html_fullscreen: bool,
    pub show_safe_mode_notice: bool,
    pub syntax_highlighting: bool,
    pub line_wrapping: bool,
}

pub const fn resolve_code_view_state(input: CodeViewInput) -> CodeViewState {
    let large_text_safe_mode = is_large_text_safe_mode(input.file_size_bytes);
    let show_html_preview = input.is_html && matches!(input.html_view_mode, HtmlViewMode::Preview);
    CodeViewState {
        large_text_safe_mode,
        show_html_preview,
        show_html_toolbar: input.is_html,
        show_html_fullscreen: show_html_preview && input.fullscreen_requested,
        show_safe_mode_notice: large_text_safe_mode && !show_html_preview,
        syntax_highlighting: !large_text_safe_mode,
        line_wrapping: !large_text_safe_mode,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaViewerTransform {
    pub scale: f32,
    pub rotation_degrees: u16,
}

impl Default for MediaViewerTransform {
    fn default() -> Self {
        Self {
            scale: 1.0,
            rotation_degrees: 0,
        }
    }
}

/// Wheel delta (px) to zoom exponent, tuned to follow a pinch roughly 1:1.
const PINCH_SENSITIVITY: f32 = 0.01;

/// Zoom multiplier for a wheel delta in pixels. Symmetric, so zooming out and
/// back by the same distance returns to the start.
pub fn pinch_zoom_factor(delta_y: f32) -> f32 {
    (-delta_y * PINCH_SENSITIVITY).exp()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZoomStep {
    Add(f32),
    Multiply(f32),
}

/// The zoom range and button step of one media viewer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomPolicy {
    pub min: f32,
    pub max: f32,
    pub step: ZoomStep,
}

pub const IMAGE_ZOOM: ZoomPolicy = ZoomPolicy {
    min: 0.25,
    max: 8.0,
    step: ZoomStep::Multiply(1.25),
};
pub const VIDEO_ZOOM: ZoomPolicy = ZoomPolicy {
    min: 0.25,
    max: 5.0,
    step: ZoomStep::Add(0.25),
};
pub const PDF_ZOOM: ZoomPolicy = ZoomPolicy {
    min: 0.5,
    max: 3.0,
    step: ZoomStep::Add(0.25),
};

impl MediaViewerTransform {
    pub fn zoom_in(&mut self, policy: ZoomPolicy) {
        self.zoom_to(
            policy,
            match policy.step {
                ZoomStep::Add(step) => self.scale + step,
                ZoomStep::Multiply(step) => self.scale * step,
            },
        );
    }

    pub fn zoom_out(&mut self, policy: ZoomPolicy) {
        self.zoom_to(
            policy,
            match policy.step {
                ZoomStep::Add(step) => self.scale - step,
                ZoomStep::Multiply(step) => self.scale / step,
            },
        );
    }

    pub fn zoom_to(&mut self, policy: ZoomPolicy, scale: f32) {
        self.scale = scale.clamp(policy.min, policy.max);
    }

    pub fn rotate_clockwise(&mut self) {
        self.rotation_degrees = (self.rotation_degrees + 90) % 360;
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentKind {
    Prose,
    Csv { delimiter: char },
    Html,
    Excalidraw,
    Cbase,
    Image,
    Pdf,
    Video,
    Audio,
    Text,
    UnsupportedBinary,
}

/// The dedicated viewer a file opens in instead of the text editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaViewer {
    Image,
    Video,
    Audio,
    Pdf,
}

/// The single answer to which extensions are media. `None` means the file is
/// edited as text.
pub fn media_viewer_for(path: &str) -> Option<MediaViewer> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let (stem, extension) = name.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    match extension.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "avif" | "ico" | "tiff"
        | "tif" => Some(MediaViewer::Image),
        "mp4" | "webm" | "mov" | "avi" | "mkv" | "m4v" => Some(MediaViewer::Video),
        "mp3" | "wav" | "ogg" | "m4a" | "flac" | "aac" => Some(MediaViewer::Audio),
        "pdf" => Some(MediaViewer::Pdf),
        _ => None,
    }
}

impl DocumentKind {
    pub const fn editable(self, writable_scope: bool, truncated: bool, _size: u64) -> bool {
        if !writable_scope || truncated {
            return false;
        }
        match self {
            Self::Image | Self::Pdf | Self::Video | Self::Audio | Self::UnsupportedBinary => false,
            Self::Prose
            | Self::Csv { .. }
            | Self::Html
            | Self::Excalidraw
            | Self::Cbase
            | Self::Text => true,
        }
    }
}

/// Whether a document draws the editor surface: the file header with its HTML
/// toolbar, the find bar, and the body below them.
///
/// Read-only resources (files outside every workspace root, truncated files)
/// hold no edit session. HTML still needs the surface there, because the toolbar
/// is the only way into the rendered preview and the preview reads the file over
/// HTTP rather than from the session buffer. Every other kind takes its content
/// from the session and falls back to a plain read-only view without one.
pub const fn renders_editor_surface(kind: DocumentKind, has_edit_session: bool) -> bool {
    has_edit_session || matches!(kind, DocumentKind::Html)
}

/// Binary workbook format understood by the shared read-only table surface.
pub fn is_xlsx_path(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("xlsx"))
}

pub fn detect_document_kind(path: &str, binary: bool) -> DocumentKind {
    match media_viewer_for(path) {
        Some(MediaViewer::Image) => return DocumentKind::Image,
        Some(MediaViewer::Video) => return DocumentKind::Video,
        Some(MediaViewer::Audio) => return DocumentKind::Audio,
        Some(MediaViewer::Pdf) => return DocumentKind::Pdf,
        None => {}
    }
    let extension = path
        .rsplit_once('.')
        .map(|(_, extension)| extension)
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "md" | "markdown" | "mdx" => DocumentKind::Prose,
        "csv" => DocumentKind::Csv { delimiter: ',' },
        "tsv" => DocumentKind::Csv { delimiter: '\t' },
        "html" | "htm" => DocumentKind::Html,
        "excalidraw" => DocumentKind::Excalidraw,
        "cbase" => DocumentKind::Cbase,
        _ if binary => DocumentKind::UnsupportedBinary,
        _ => DocumentKind::Text,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextSelection {
    pub anchor: usize,
    pub head: usize,
}

impl TextSelection {
    pub fn range(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
}

#[derive(Clone, Debug)]
struct BufferSnapshot {
    text: Rope,
    selection: TextSelection,
}

/// What a disk read did to an open document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalChange {
    /// The text on screen did not change.
    Unchanged,
    /// The document had no unsaved edits and now shows the disk text.
    Replaced,
    /// Unsaved edits were replayed onto the disk text and still need saving.
    Merged,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum BufferError {
    #[error("edit range {start}..{end} is outside the {len}-character document")]
    RangeOutOfBounds {
        start: usize,
        end: usize,
        len: usize,
    },
}

/// Source-of-truth editable document. Rope indices are Unicode scalar indices,
/// keeping native selection and mutation independent from UTF-8 byte width.
#[derive(Clone, Debug)]
pub struct TextBuffer {
    text: Rope,
    saved_text: Rope,
    revision: u64,
    saved_revision: u64,
    selection: TextSelection,
    undo: Vec<BufferSnapshot>,
    redo: Vec<BufferSnapshot>,
    external_revision: Option<String>,
}

impl TextBuffer {
    pub fn new(content: &str, external_revision: Option<String>) -> Self {
        let text = Rope::from_str(content);
        Self {
            saved_text: text.clone(),
            text,
            revision: 0,
            saved_revision: 0,
            selection: TextSelection::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            external_revision,
        }
    }

    pub fn content(&self) -> String {
        self.text.to_string()
    }

    pub fn len_chars(&self) -> usize {
        self.text.len_chars()
    }

    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub const fn saved_revision(&self) -> u64 {
        self.saved_revision
    }

    pub fn is_dirty(&self) -> bool {
        self.text != self.saved_text
    }

    pub const fn selection(&self) -> TextSelection {
        self.selection
    }

    pub fn set_selection(&mut self, selection: TextSelection) -> Result<(), BufferError> {
        let len = self.len_chars();
        if selection.anchor > len || selection.head > len {
            return Err(BufferError::RangeOutOfBounds {
                start: selection.anchor,
                end: selection.head,
                len,
            });
        }
        self.selection = selection;
        Ok(())
    }

    pub fn replace_chars(
        &mut self,
        range: Range<usize>,
        replacement: &str,
    ) -> Result<(), BufferError> {
        let len = self.len_chars();
        if range.start > range.end || range.end > len {
            return Err(BufferError::RangeOutOfBounds {
                start: range.start,
                end: range.end,
                len,
            });
        }
        self.push_undo_snapshot();
        self.text.remove(range.clone());
        self.text.insert(range.start, replacement);
        let caret = range.start + replacement.chars().count();
        self.selection = TextSelection {
            anchor: caret,
            head: caret,
        };
        self.revision = self.revision.wrapping_add(1);
        self.redo.clear();
        Ok(())
    }

    pub fn replace_all(&mut self, content: &str) {
        if self.text == Rope::from_str(content) {
            return;
        }
        self.push_undo_snapshot();
        self.text = Rope::from_str(content);
        let caret = self.text.len_chars();
        self.selection = TextSelection {
            anchor: caret,
            head: caret,
        };
        self.revision = self.revision.wrapping_add(1);
        self.redo.clear();
    }

    /// Update durability state from an editor that owns its own undo history.
    /// The native engine already determined that the document changed. Adopt
    /// its persistent rope without rebuilding text or duplicating undo history.
    pub fn adopt_native_snapshot(&mut self, snapshot: Rope) {
        self.text = snapshot;
        self.revision = self.revision.wrapping_add(1);
        self.undo.clear();
        self.redo.clear();
        let len = self.text.len_chars();
        self.selection.anchor = self.selection.anchor.min(len);
        self.selection.head = self.selection.head.min(len);
    }

    pub fn adopt_native_text(&mut self, content: &str) {
        let next = Rope::from_str(content);
        if self.text == next {
            return;
        }
        self.text = next;
        self.revision = self.revision.wrapping_add(1);
        self.undo.clear();
        self.redo.clear();
        let len = self.text.len_chars();
        self.selection.anchor = self.selection.anchor.min(len);
        self.selection.head = self.selection.head.min(len);
    }

    pub fn undo(&mut self) -> bool {
        let Some(snapshot) = self.undo.pop() else {
            return false;
        };
        self.redo.push(BufferSnapshot {
            text: self.text.clone(),
            selection: self.selection,
        });
        self.text = snapshot.text;
        self.selection = snapshot.selection;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(snapshot) = self.redo.pop() else {
            return false;
        };
        self.undo.push(BufferSnapshot {
            text: self.text.clone(),
            selection: self.selection,
        });
        self.text = snapshot.text;
        self.selection = snapshot.selection;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn mark_saved(&mut self, revision: u64, content: &str, external_revision: Option<String>) {
        self.saved_revision = self.saved_revision.max(revision.min(self.revision));
        self.saved_text = Rope::from_str(content);
        self.external_revision = external_revision;
    }

    /// Reconciles the document with freshly read disk text: a read matching
    /// what was last saved changes nothing, clean text is replaced, and unsaved
    /// edits are merged so an external change never overwrites them.
    pub fn apply_external_change(
        &mut self,
        content: &str,
        external_revision: Option<String>,
    ) -> ExternalChange {
        self.external_revision = external_revision;
        let disk = Rope::from_str(content);
        if disk == self.saved_text {
            return ExternalChange::Unchanged;
        }
        let base = std::mem::replace(&mut self.saved_text, disk);
        if self.text == self.saved_text {
            self.saved_revision = self.revision;
            return ExternalChange::Unchanged;
        }
        self.revision = self.revision.wrapping_add(1);
        let change = if self.text == base {
            self.text = self.saved_text.clone();
            self.saved_revision = self.revision;
            self.undo.clear();
            self.redo.clear();
            ExternalChange::Replaced
        } else {
            self.push_undo_snapshot();
            self.text = Rope::from_str(&merge_text_changes(
                &base.to_string(),
                &self.text.to_string(),
                content,
            ));
            self.redo.clear();
            ExternalChange::Merged
        };
        let len = self.len_chars();
        self.selection = TextSelection {
            anchor: self.selection.anchor.min(len),
            head: self.selection.head.min(len),
        };
        change
    }

    fn push_undo_snapshot(&mut self) {
        self.undo.push(BufferSnapshot {
            text: self.text.clone(),
            selection: self.selection,
        });
        if self.undo.len() > 256 {
            self.undo.remove(0);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveRequest {
    pub revision: u64,
    pub content: String,
}

/// Save scheduling for one open document.
///
/// - The first unsaved edit schedules a save [`AUTOSAVE_DELAY_MS`] later. Further
///   edits do not push it back, so continuous typing still saves regularly.
/// - Only one write is in flight; a save due during a write queues exactly one
///   follow-up with the latest text.
/// - A failed write leaves the text unsaved and reports the error. The next edit
///   schedules the next attempt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutosaveCoordinator {
    save_due_ms: Option<u64>,
    in_flight: Option<SaveRequest>,
    save_again: bool,
    last_error: Option<String>,
}

impl AutosaveCoordinator {
    /// Records an edit. Returns the deadline when this edit scheduled the
    /// save, so the host arms one timer per scheduled save.
    pub fn on_edit(&mut self, now_ms: u64) -> Option<u64> {
        if self.save_due_ms.is_some() {
            return None;
        }
        let due = now_ms.saturating_add(AUTOSAVE_DELAY_MS);
        self.save_due_ms = Some(due);
        Some(due)
    }

    pub fn save_now(&mut self, buffer: &TextBuffer) -> Option<SaveRequest> {
        self.save_due_ms = None;
        if self.in_flight.is_some() {
            self.save_again = true;
            return None;
        }
        if !buffer.is_dirty() {
            return None;
        }
        let request = SaveRequest {
            revision: buffer.revision(),
            content: buffer.content(),
        };
        self.in_flight = Some(request.clone());
        Some(request)
    }

    pub fn poll(&mut self, now_ms: u64, buffer: &TextBuffer) -> Option<SaveRequest> {
        if self.save_due_ms.is_none_or(|due| now_ms < due) {
            return None;
        }
        self.save_now(buffer)
    }

    pub fn finish(
        &mut self,
        now_ms: u64,
        result: Result<Option<String>, String>,
        buffer: &mut TextBuffer,
    ) -> bool {
        let Some(request) = self.in_flight.take() else {
            return false;
        };
        match result {
            Ok(external_revision) => {
                buffer.mark_saved(request.revision, &request.content, external_revision);
                self.last_error = None;
            }
            Err(error) => self.last_error = Some(error),
        }
        if std::mem::take(&mut self.save_again) {
            self.save_due_ms = Some(now_ms);
        }
        true
    }

    pub fn in_flight(&self) -> Option<&SaveRequest> {
        self.in_flight.as_ref()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FindModel {
    query: String,
    match_case: bool,
    matches: Arc<[Range<usize>]>,
    active: Option<usize>,
}

impl FindModel {
    pub fn update(&mut self, content: &str, query: &str, match_case: bool) {
        self.query = query.into();
        self.match_case = match_case;
        self.matches = Arc::default();
        let mut matches = Vec::new();
        self.active = None;
        if query.is_empty() {
            return;
        }
        let (haystack, needle) = if match_case {
            (content.to_string(), query.to_string())
        } else {
            (content.to_lowercase(), query.to_lowercase())
        };
        let mut offset = 0;
        while let Some(found) = haystack[offset..].find(&needle) {
            let start = offset + found;
            let end = start + needle.len();
            matches.push(start..end);
            offset = end.max(start + 1);
            if offset >= haystack.len() {
                break;
            }
        }
        self.matches = Arc::from(matches);
        if !self.matches.is_empty() {
            self.active = Some(0);
        }
    }

    /// Native search has already computed exact byte ranges on its worker.
    /// Sharing them avoids a second scan and a second UI-thread range copy.
    pub fn adopt_matches(
        &mut self,
        query: &str,
        matches: Arc<[Range<usize>]>,
        active: Option<usize>,
    ) {
        self.query = query.into();
        self.match_case = false;
        self.active = active
            .filter(|&index| index < matches.len())
            .or_else(|| (!matches.is_empty()).then_some(0));
        self.matches = matches;
    }

    pub fn next_match(&mut self) -> Option<&Range<usize>> {
        if self.matches.is_empty() {
            return None;
        }
        self.active = Some((self.active.unwrap_or(0) + 1) % self.matches.len());
        self.active_match()
    }

    pub fn previous_match(&mut self) -> Option<&Range<usize>> {
        if self.matches.is_empty() {
            return None;
        }
        let active = self.active.unwrap_or(0);
        self.active = Some(if active == 0 {
            self.matches.len() - 1
        } else {
            active - 1
        });
        self.active_match()
    }

    pub fn matches(&self) -> &[Range<usize>] {
        &self.matches
    }

    pub const fn active_index(&self) -> Option<usize> {
        self.active
    }

    pub fn active_match(&self) -> Option<&Range<usize>> {
        self.active.and_then(|index| self.matches.get(index))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FrontmatterValue {
    String(String),
    Date(String),
    Number(String),
    Boolean(bool),
    ScalarList(Vec<serde_yaml::Value>),
    Nested(serde_yaml::Value),
    Null,
}

impl FrontmatterValue {
    pub fn display(&self) -> String {
        match self {
            Self::String(value) | Self::Number(value) | Self::Date(value) => value.clone(),
            Self::Boolean(value) => value.to_string(),
            Self::ScalarList(values) => values
                .iter()
                .map(|value| match value {
                    serde_yaml::Value::String(value) => value.clone(),
                    _ => yaml_value_text(value),
                })
                .collect::<Vec<_>>()
                .join(", "),
            Self::Nested(value) => yaml_value_text(value),
            Self::Null => String::new(),
        }
    }

    pub const fn is_editable(&self) -> bool {
        !matches!(self, Self::Nested(_))
    }

    pub fn with_edited_text(&self, input: &str) -> Self {
        match self {
            Self::Number(_) => Self::Number(
                input
                    .parse::<f64>()
                    .ok()
                    .filter(|number| number.is_finite())
                    .map_or_else(|| "0".into(), |number| number.to_string()),
            ),
            Self::Date(_) => Self::Date(input.into()),
            Self::Boolean(_) if input.eq_ignore_ascii_case("true") => Self::Boolean(true),
            Self::Boolean(_) if input.eq_ignore_ascii_case("false") => Self::Boolean(false),
            Self::ScalarList(_) => Self::ScalarList(
                input
                    .split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(|item| {
                        serde_yaml::from_str(item)
                            .unwrap_or_else(|_| serde_yaml::Value::String(item.to_string()))
                    })
                    .collect(),
            ),
            Self::Nested(_) => self.clone(),
            _ => Self::String(input.into()),
        }
    }

    pub const fn kind_label(&self) -> &'static str {
        match self {
            Self::String(_) => "text",
            Self::Date(_) => "date",
            Self::Number(_) => "number",
            Self::Boolean(_) => "boolean",
            Self::ScalarList(_) => "list",
            Self::Nested(_) => "structured",
            Self::Null => "empty",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyType {
    Text,
    Number,
    Checkbox,
    Date,
    Tags,
}

fn is_date_text(value: &str) -> bool {
    value.len() == 10
        && value.as_bytes()[4] == b'-'
        && value.as_bytes()[7] == b'-'
        && value
            .chars()
            .enumerate()
            .all(|(index, ch)| index == 4 || index == 7 || ch.is_ascii_digit())
}

impl FrontmatterValue {
    pub fn convert_to(&self, kind: PropertyType, today: &str) -> Self {
        match kind {
            PropertyType::Text => Self::String(self.display()),
            PropertyType::Number => match self {
                Self::Number(_) => self.clone(),
                _ => Self::Number("0".into()),
            },
            PropertyType::Checkbox => Self::Boolean(match self {
                Self::Null => false,
                Self::Boolean(value) => *value,
                Self::String(value) => !value.is_empty(),
                Self::Number(value) => value.parse::<f64>().is_ok_and(|number| number != 0.0),
                _ => true,
            }),
            PropertyType::Date => match self {
                Self::Date(_) => self.clone(),
                _ => Self::Date(today.into()),
            },
            PropertyType::Tags => match self {
                Self::ScalarList(_) => self.clone(),
                Self::String(value) if !value.is_empty() => {
                    Self::ScalarList(vec![serde_yaml::Value::String(value.clone())])
                }
                _ => Self::ScalarList(Vec::new()),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FrontmatterDocument {
    pub properties: IndexMap<String, FrontmatterValue>,
    pub body: text::SourceSnapshot,
    pub raw_yaml: String,
    pub had_frontmatter: bool,
    pub parse_error: Option<String>,
    properties_dirty: bool,
    original_properties: IndexMap<String, FrontmatterValue>,
}

impl FrontmatterDocument {
    /// Adopt the engine-owned body without copying its unchanged prefix/suffix.
    /// Header edits use `parse`; body transactions retain the existing YAML.
    pub fn adopt_body_snapshot(&mut self, source: &ropey::Rope, body_start: usize) {
        self.body = text::SourceSnapshot::from_rope(source.byte_slice(body_start..).into());
    }

    pub fn parse(content: &str) -> Self {
        let Some((raw_yaml, body)) = split_frontmatter(content) else {
            return Self {
                properties: IndexMap::new(),
                body: content.into(),
                raw_yaml: String::new(),
                had_frontmatter: false,
                parse_error: None,
                properties_dirty: false,
                original_properties: IndexMap::new(),
            };
        };
        let parsed = serde_yaml::from_str::<serde_yaml::Value>(&raw_yaml);
        let (properties, parse_error) = match parsed {
            Ok(serde_yaml::Value::Mapping(mapping)) => {
                let mut properties = IndexMap::new();
                for (key, value) in mapping {
                    let key = match key {
                        serde_yaml::Value::String(key) => key,
                        other => yaml_value_text(&other),
                    };
                    properties.insert(key, frontmatter_value(value));
                }
                (properties, None)
            }
            Ok(serde_yaml::Value::Null) => (IndexMap::new(), None),
            Ok(_) => (IndexMap::new(), None),
            Err(error) => (IndexMap::new(), Some(error.to_string())),
        };
        let original_properties = properties.clone();
        Self {
            properties,
            body: body.into(),
            raw_yaml,
            had_frontmatter: true,
            parse_error,
            properties_dirty: false,
            original_properties,
        }
    }

    pub fn set_property_text(&mut self, key: &str, input: &str) -> bool {
        let Some(value) = self.properties.get_mut(key) else {
            return false;
        };
        let edited = value.with_edited_text(input);
        if *value == edited {
            return false;
        }
        *value = edited;
        self.parse_error = None;
        self.properties_dirty = true;
        true
    }

    pub fn set_property_value(&mut self, key: &str, value: FrontmatterValue) -> bool {
        if self.properties.get(key) == Some(&value) {
            return false;
        }
        self.properties.insert(key.to_string(), value);
        self.properties_dirty = true;
        self.parse_error = None;
        true
    }

    pub fn insert_property(&mut self, key: String) -> bool {
        let key = key.trim();
        if key.is_empty() || self.properties.contains_key(key) {
            return false;
        }
        self.properties
            .insert(key.to_string(), FrontmatterValue::String(String::new()));
        self.parse_error = None;
        self.properties_dirty = true;
        true
    }

    pub fn remove_property(&mut self, key: &str) -> bool {
        let removed = self.properties.shift_remove(key).is_some();
        self.properties_dirty |= removed;
        removed
    }

    pub fn serialize_yaml(&self) -> String {
        let mut mapping = serde_yaml::Mapping::new();
        for (key, value) in &self.properties {
            mapping.insert(
                serde_yaml::Value::String(key.clone()),
                frontmatter_to_yaml(value),
            );
        }
        serde_yaml::to_string(&mapping)
            .unwrap_or_default()
            .trim_start_matches("---\n")
            .to_string()
    }

    pub fn combine(&self) -> String {
        if self.had_frontmatter && (!self.properties_dirty || self.parse_error.is_some()) {
            return format!("---\n{}\n---\n{}", self.raw_yaml, self.body);
        }
        if !self.had_frontmatter && self.properties.is_empty() {
            return self.body.to_string();
        }
        let yaml = if self.had_frontmatter {
            patch_frontmatter_yaml(&self.raw_yaml, &self.original_properties, &self.properties)
                .unwrap_or_else(|| self.serialize_yaml())
        } else {
            self.serialize_yaml()
        };
        format!("---\n{}\n---\n{}", yaml.trim_end(), self.body)
    }
}

fn serialize_frontmatter_property(key: &str, value: &FrontmatterValue) -> String {
    let mut mapping = serde_yaml::Mapping::new();
    mapping.insert(
        serde_yaml::Value::String(key.to_string()),
        frontmatter_to_yaml(value),
    );
    serde_yaml::to_string(&mapping)
        .unwrap_or_default()
        .trim_start_matches("---\n")
        .trim_end()
        .to_string()
}

fn top_level_yaml_key(line: &str) -> Option<String> {
    let line = line.trim_end_matches(['\r', '\n']);
    let first = line.chars().next();
    if line.is_empty()
        || first.is_some_and(char::is_whitespace)
        || first.is_some_and(|character| matches!(character, '#' | '-' | '?' | '{' | '[' | '%'))
    {
        return None;
    }
    let mut single_quoted = false;
    let mut double_quoted = false;
    let mut escaped = false;
    let bytes = line.as_bytes();
    for (index, character) in line.char_indices() {
        match character {
            '\\' if double_quoted => escaped = !escaped,
            '"' if !single_quoted && !escaped => double_quoted = !double_quoted,
            '\'' if !double_quoted => single_quoted = !single_quoted,
            ':' if !single_quoted
                && !double_quoted
                && bytes
                    .get(index + 1)
                    .is_none_or(|next| next.is_ascii_whitespace()) =>
            {
                let key = &line[..index];
                let parsed =
                    serde_yaml::from_str::<serde_yaml::Value>(&format!("{key}: null")).ok()?;
                let serde_yaml::Value::Mapping(mapping) = parsed else {
                    return None;
                };
                let key = mapping.into_iter().next()?.0;
                return Some(match key {
                    serde_yaml::Value::String(key) => key,
                    other => yaml_value_text(&other),
                });
            }
            _ => escaped = false,
        }
    }
    None
}

fn top_level_yaml_spans(raw_yaml: &str) -> Option<IndexMap<String, Range<usize>>> {
    let mut starts = Vec::new();
    let mut offset = 0usize;
    for line in raw_yaml.split_inclusive('\n') {
        let trimmed = line.trim();
        let indentless_sequence = line.starts_with("- ") || trimmed == "-";
        if !indentless_sequence
            && !trimmed.is_empty()
            && !trimmed.starts_with('#')
            && !line.chars().next().is_some_and(char::is_whitespace)
        {
            let key = top_level_yaml_key(line)?;
            starts.push((key, offset));
        }
        offset += line.len();
    }
    let mut spans = IndexMap::new();
    for (index, (key, start)) in starts.iter().enumerate() {
        let tentative_end = starts
            .get(index + 1)
            .map(|(_, start)| *start)
            .unwrap_or(raw_yaml.len());
        let mut end = tentative_end;
        let block = &raw_yaml[*start..tentative_end];
        for line in block
            .split_inclusive('\n')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            if line.trim().is_empty() || line.trim_start().starts_with('#') {
                end = end.saturating_sub(line.len());
            } else {
                break;
            }
        }
        if spans.insert(key.clone(), *start..end).is_some() {
            return None;
        }
    }
    Some(spans)
}

fn patch_frontmatter_yaml(
    raw_yaml: &str,
    original: &IndexMap<String, FrontmatterValue>,
    current: &IndexMap<String, FrontmatterValue>,
) -> Option<String> {
    let spans = top_level_yaml_spans(raw_yaml)?;
    let mut replacements = Vec::new();
    for (key, original_value) in original {
        let current_value = current.get(key);
        if current_value == Some(original_value) {
            continue;
        }
        let span = spans.get(key)?.clone();
        let replacement = current_value
            .map(|value| serialize_frontmatter_property(key, value))
            .unwrap_or_default();
        replacements.push((span, replacement));
    }

    let mut patched = raw_yaml.to_string();
    for (span, mut replacement) in replacements.into_iter().rev() {
        if raw_yaml[span.clone()].ends_with('\n') && !replacement.is_empty() {
            replacement.push('\n');
        }
        patched.replace_range(span, &replacement);
    }
    for (key, value) in current {
        if original.contains_key(key) {
            continue;
        }
        if !patched.is_empty() && !patched.ends_with('\n') {
            patched.push('\n');
        }
        patched.push_str(&serialize_frontmatter_property(key, value));
    }
    Some(patched)
}

/// Byte boundary of the body, without YAML parsing or a body allocation.
pub fn frontmatter_body_start(content: &str) -> usize {
    let Some(rest) = content
        .strip_prefix("---\r\n")
        .or_else(|| content.strip_prefix("---\n"))
    else {
        return 0;
    };
    let mut offset = content.len() - rest.len();
    for line in rest.split_inclusive('\n') {
        offset += line.len();
        if line.trim_end_matches(['\r', '\n']) == "---" {
            return offset;
        }
    }
    0
}

fn split_frontmatter(content: &str) -> Option<(String, String)> {
    let normalized_start = content
        .strip_prefix("---\r\n")
        .or_else(|| content.strip_prefix("---\n"))?;
    let mut offset = content.len() - normalized_start.len();
    for line in normalized_start.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed == "---" {
            let yaml_end = offset - (content.len() - normalized_start.len());
            let yaml = &normalized_start[..yaml_end];
            offset += line.len();
            return Some((
                yaml.trim_end_matches(['\r', '\n']).to_string(),
                content[offset..].to_string(),
            ));
        }
        offset += line.len();
    }
    None
}

fn yaml_value_text(value: &serde_yaml::Value) -> String {
    serde_yaml::to_string(value)
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn frontmatter_value(value: serde_yaml::Value) -> FrontmatterValue {
    match value {
        serde_yaml::Value::Null => FrontmatterValue::Null,
        serde_yaml::Value::Bool(value) => FrontmatterValue::Boolean(value),
        serde_yaml::Value::Number(value) => FrontmatterValue::Number(value.to_string()),
        serde_yaml::Value::String(value) if is_date_text(&value) => FrontmatterValue::Date(value),
        serde_yaml::Value::String(value) => FrontmatterValue::String(value),
        serde_yaml::Value::Sequence(values)
            if values.iter().all(|value| {
                matches!(
                    value,
                    serde_yaml::Value::Null
                        | serde_yaml::Value::Bool(_)
                        | serde_yaml::Value::Number(_)
                        | serde_yaml::Value::String(_)
                )
            }) =>
        {
            FrontmatterValue::ScalarList(values)
        }
        other => FrontmatterValue::Nested(other),
    }
}

fn frontmatter_to_yaml(value: &FrontmatterValue) -> serde_yaml::Value {
    match value {
        FrontmatterValue::String(value) | FrontmatterValue::Date(value) => {
            serde_yaml::Value::String(value.clone())
        }
        FrontmatterValue::Number(value) => {
            serde_yaml::from_str(value).unwrap_or_else(|_| serde_yaml::Value::String(value.clone()))
        }
        FrontmatterValue::Boolean(value) => serde_yaml::Value::Bool(*value),
        FrontmatterValue::ScalarList(values) => serde_yaml::Value::Sequence(values.clone()),
        FrontmatterValue::Nested(value) => value.clone(),
        FrontmatterValue::Null => serde_yaml::Value::Null,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsvGrid {
    pub rows: Vec<Vec<String>>,
    pub column_count: usize,
    pub delimiter: char,
    pub eol: &'static str,
    pub trailing_newline: bool,
}

impl CsvGrid {
    pub fn parse(input: &str, delimiter: char) -> Self {
        let text = input.strip_prefix('\u{feff}').unwrap_or(input);
        let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let trailing_newline = text.ends_with('\n');
        if text.is_empty() {
            return Self::empty(delimiter);
        }
        let mut rows = Vec::new();
        let mut row = Vec::new();
        let mut field = String::new();
        let mut chars = text.chars().peekable();
        let mut in_quotes = false;
        while let Some(character) = chars.next() {
            if in_quotes {
                if character == '"' {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        field.push('"');
                    } else {
                        in_quotes = false;
                    }
                } else {
                    field.push(character);
                }
            } else if character == '"' {
                in_quotes = true;
            } else if character == delimiter {
                row.push(std::mem::take(&mut field));
            } else if character == '\r' || character == '\n' {
                if character == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            } else {
                field.push(character);
            }
        }
        if !field.is_empty() || !row.is_empty() {
            row.push(field);
            rows.push(row);
        }
        let column_count = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
        for row in &mut rows {
            row.resize(column_count, String::new());
        }
        Self {
            rows,
            column_count,
            delimiter,
            eol,
            trailing_newline,
        }
    }

    pub fn empty(delimiter: char) -> Self {
        Self {
            rows: vec![vec![String::new()]],
            column_count: 1,
            delimiter,
            eol: "\n",
            trailing_newline: false,
        }
    }

    pub fn set_cell(&mut self, row: usize, column: usize, value: String) -> bool {
        let Some(cell) = self.rows.get_mut(row).and_then(|row| row.get_mut(column)) else {
            return false;
        };
        *cell = value;
        true
    }

    pub fn cell(&self, row: usize, column: usize) -> Option<&str> {
        self.rows
            .get(row)
            .and_then(|row| row.get(column))
            .map(String::as_str)
    }

    pub fn add_row(&mut self, at: Option<usize>) {
        let index = at.unwrap_or(self.rows.len()).min(self.rows.len());
        self.rows
            .insert(index, vec![String::new(); self.column_count]);
    }

    pub fn add_column(&mut self, at: Option<usize>) {
        let index = at.unwrap_or(self.column_count).min(self.column_count);
        for row in &mut self.rows {
            row.insert(index, String::new());
        }
        self.column_count += 1;
    }

    pub fn delete_row(&mut self, row: usize) -> bool {
        if row >= self.rows.len() {
            return false;
        }
        self.rows.remove(row);
        if self.rows.is_empty() {
            self.rows.push(vec![String::new(); self.column_count]);
        }
        true
    }

    pub fn delete_column(&mut self, column: usize) -> bool {
        if column >= self.column_count {
            return false;
        }
        if self.column_count == 1 {
            *self = Self::empty(self.delimiter);
            return true;
        }
        for row in &mut self.rows {
            row.remove(column);
        }
        self.column_count -= 1;
        true
    }

    pub fn write_block(&mut self, at_row: usize, at_column: usize, block: &[Vec<String>]) {
        if block.is_empty() {
            return;
        }
        let block_width = block.iter().map(Vec::len).max().unwrap_or(0);
        let next_columns = self.column_count.max(at_column + block_width).max(1);
        let next_rows = self.rows.len().max(at_row + block.len()).max(1);
        self.rows
            .resize_with(next_rows, || vec![String::new(); next_columns]);
        for row in &mut self.rows {
            row.resize(next_columns, String::new());
        }
        self.column_count = next_columns;
        for (row_offset, source_row) in block.iter().enumerate() {
            for (column_offset, value) in source_row.iter().enumerate() {
                self.rows[at_row + row_offset][at_column + column_offset] = value.clone();
            }
        }
    }

    pub fn selected_tsv(&self, anchor: (usize, usize), active: (usize, usize)) -> String {
        let min_row = anchor.0.min(active.0);
        let max_row = anchor
            .0
            .max(active.0)
            .min(self.rows.len().saturating_sub(1));
        let min_column = anchor.1.min(active.1);
        let max_column = anchor
            .1
            .max(active.1)
            .min(self.column_count.saturating_sub(1));
        self.rows[min_row..=max_row]
            .iter()
            .map(|row| row[min_column..=max_column].join("\t"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn serialize(&self) -> String {
        let delimiter = self.delimiter.to_string();
        let mut output = self
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|field| encode_csv_field(field, self.delimiter))
                    .collect::<Vec<_>>()
                    .join(&delimiter)
            })
            .collect::<Vec<_>>()
            .join(self.eol);
        if self.trailing_newline {
            output.push_str(self.eol);
        }
        output
    }
}

fn encode_csv_field(field: &str, delimiter: char) -> String {
    if field
        .chars()
        .any(|character| matches!(character, '"' | '\n' | '\r') || character == delimiter)
    {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.into()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkdownCommand {
    Bold,
    Italic,
    Highlight,
    InlineCode,
    Link,
    BulletList,
    NumberedList,
    TaskList,
    Quote,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownEdit {
    pub content: String,
    pub selection: Range<usize>,
}

pub fn apply_markdown_command(
    content: &str,
    selection: Range<usize>,
    command: MarkdownCommand,
) -> Option<MarkdownEdit> {
    if selection.start > selection.end
        || selection.end > content.len()
        || !content.is_char_boundary(selection.start)
        || !content.is_char_boundary(selection.end)
    {
        return None;
    }
    let selected = &content[selection.clone()];
    let (replacement, inner_start, inner_len) = match command {
        MarkdownCommand::Bold => (format!("**{selected}**"), 2, selected.len()),
        MarkdownCommand::Italic => (format!("*{selected}*"), 1, selected.len()),
        MarkdownCommand::Highlight => (format!("=={selected}=="), 2, selected.len()),
        MarkdownCommand::InlineCode => (format!("`{selected}`"), 1, selected.len()),
        MarkdownCommand::Link => {
            let label = if selected.is_empty() {
                "link"
            } else {
                selected
            };
            (format!("[{label}](url)"), 1, label.len())
        }
        MarkdownCommand::BulletList
        | MarkdownCommand::NumberedList
        | MarkdownCommand::TaskList
        | MarkdownCommand::Quote => {
            let start = content[..selection.start]
                .rfind('\n')
                .map_or(0, |index| index + 1);
            let end = content[selection.end..]
                .find('\n')
                .map_or(content.len(), |index| selection.end + index);
            let block = &content[start..end];
            let replacement = block
                .lines()
                .enumerate()
                .map(|(index, line)| match command {
                    MarkdownCommand::BulletList => format!("- {line}"),
                    MarkdownCommand::NumberedList => format!("{}. {line}", index + 1),
                    MarkdownCommand::TaskList => format!("- [ ] {line}"),
                    MarkdownCommand::Quote => format!("> {line}"),
                    _ => unreachable!(),
                })
                .collect::<Vec<_>>()
                .join("\n");
            let replacement_len = replacement.len();
            let mut next = String::with_capacity(content.len() + replacement_len);
            next.push_str(&content[..start]);
            next.push_str(&replacement);
            next.push_str(&content[end..]);
            return Some(MarkdownEdit {
                content: next,
                selection: start..start + replacement_len,
            });
        }
    };
    let mut next = String::with_capacity(content.len() + replacement.len());
    next.push_str(&content[..selection.start]);
    next.push_str(&replacement);
    next.push_str(&content[selection.end..]);
    let start = selection.start + inner_start;
    Some(MarkdownEdit {
        content: next,
        selection: start..start + inner_len,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_snapshot_adoption_preserves_yaml_and_does_not_flatten_source() {
        let header = "---\n# keep comment\ncount: 42\ntags: [one, two]\n---\n";
        let mut document = FrontmatterDocument::parse(&format!("{header}old"));
        let source =
            ropey::Rope::from_str(&format!("{header}日本語\n{}", "body\n".repeat(100_000)));
        document.adopt_body_snapshot(&source, header.len());
        assert!(!document.body.is_materialized());
        assert_eq!(document.body.len(), source.len_bytes() - header.len());
        assert_eq!(
            document.properties.get("count"),
            Some(&FrontmatterValue::Number("42".into()))
        );
        let cloned = document.clone();
        assert!(!cloned.body.is_materialized());
        assert_eq!(document.combine(), source.to_string());
        assert!(document.combine().starts_with(header));
    }

    #[test]
    fn dispatch_matches_original_extension_families_and_large_safe_mode() {
        assert_eq!(
            detect_document_kind("README.MD", false),
            DocumentKind::Prose
        );
        assert_eq!(
            detect_document_kind("data.tsv", false),
            DocumentKind::Csv { delimiter: '\t' }
        );
        assert_eq!(
            detect_document_kind("drawing.excalidraw", false),
            DocumentKind::Excalidraw
        );
        assert_eq!(
            detect_document_kind("blob.bin", true),
            DocumentKind::UnsupportedBinary
        );
        assert!(DocumentKind::Excalidraw.editable(true, false, 1024));
        assert!(DocumentKind::Excalidraw.editable(true, false, LARGE_TEXT_SAFE_MODE_BYTES + 1));
        assert!(DocumentKind::Cbase.editable(true, false, LARGE_TEXT_SAFE_MODE_BYTES));
        assert!(DocumentKind::Cbase.editable(true, false, LARGE_TEXT_SAFE_MODE_BYTES + 1));
        assert!(DocumentKind::Prose.editable(true, false, LARGE_TEXT_SAFE_MODE_BYTES + 1));
        assert!(!DocumentKind::Text.editable(false, false, 1));

        let mut transform = MediaViewerTransform::default();
        for _ in 0..30 {
            transform.zoom_in(VIDEO_ZOOM);
        }
        assert_eq!(transform.scale, 5.0);
        transform.rotate_clockwise();
        transform.rotate_clockwise();
        assert_eq!(transform.rotation_degrees, 180);
        transform.reset();
        assert_eq!(transform, MediaViewerTransform::default());
    }

    #[test]
    fn media_extensions_have_one_viewer_each() {
        assert_eq!(media_viewer_for("a/b.PNG"), Some(MediaViewer::Image));
        assert_eq!(media_viewer_for("clip.mkv"), Some(MediaViewer::Video));
        for name in ["a.mp3", "a.wav", "a.ogg", "a.m4a", "a.flac", "a.aac"] {
            assert_eq!(media_viewer_for(name), Some(MediaViewer::Audio), "{name}");
            assert_eq!(detect_document_kind(name, false), DocumentKind::Audio);
        }
        assert_eq!(media_viewer_for("doc.pdf"), Some(MediaViewer::Pdf));
        assert_eq!(media_viewer_for("notes.md"), None);
        assert_eq!(media_viewer_for("LICENSE"), None);
        assert_eq!(media_viewer_for(".mp3"), None);
        assert!(!DocumentKind::Audio.editable(true, false, 1));
    }

    #[test]
    fn large_scenes_stay_in_the_canvas_and_large_tables_fall_back_to_text() {
        let large = Some(LARGE_TEXT_SAFE_MODE_BYTES + 1);
        let small = Some(1);
        for viewer in [
            StructuredViewer::Scene,
            StructuredViewer::Base,
            StructuredViewer::Spreadsheet,
        ] {
            assert!(opens_in_structured_viewer(viewer, small));
        }
        assert!(opens_in_structured_viewer(StructuredViewer::Scene, large));
        assert!(!opens_in_structured_viewer(StructuredViewer::Base, large));
        assert!(!opens_in_structured_viewer(
            StructuredViewer::Spreadsheet,
            large
        ));
    }

    #[test]
    fn image_zoom_steps_multiply_and_stay_in_range() {
        let mut transform = MediaViewerTransform::default();
        transform.zoom_in(IMAGE_ZOOM);
        assert_eq!(transform.scale, 1.25);
        transform.zoom_out(IMAGE_ZOOM);
        assert_eq!(transform.scale, 1.0);
        transform.zoom_to(IMAGE_ZOOM, 100.0);
        assert_eq!(transform.scale, 8.0);
        transform.zoom_to(IMAGE_ZOOM, 0.01);
        assert_eq!(transform.scale, 0.25);

        transform.zoom_to(PDF_ZOOM, 0.01);
        assert_eq!(transform.scale, 0.5);
    }

    #[test]
    fn pinch_zoom_grows_on_negative_deltas_and_is_symmetric() {
        assert!(pinch_zoom_factor(-10.0) > 1.0);
        assert!(pinch_zoom_factor(10.0) < 1.0);
        assert_eq!(pinch_zoom_factor(0.0), 1.0);
        assert!((pinch_zoom_factor(-37.0) * pinch_zoom_factor(37.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn large_text_safe_mode_centralizes_code_and_html_view_state() {
        assert!(!is_large_text_safe_mode(None));
        assert!(!is_large_text_safe_mode(Some(LARGE_TEXT_SAFE_MODE_BYTES)));
        assert!(is_large_text_safe_mode(Some(
            LARGE_TEXT_SAFE_MODE_BYTES + 1
        )));

        let large = resolve_code_view_state(CodeViewInput {
            file_size_bytes: Some(LARGE_TEXT_SAFE_MODE_BYTES + 1),
            ..CodeViewInput::default()
        });
        assert!(large.large_text_safe_mode);
        assert!(large.show_safe_mode_notice);
        assert!(!large.syntax_highlighting);
        assert!(!large.line_wrapping);
        assert!(!large.show_html_preview);

        let html_preview = resolve_code_view_state(CodeViewInput {
            file_size_bytes: Some(LARGE_TEXT_SAFE_MODE_BYTES + 1),
            is_html: true,
            fullscreen_requested: true,
            ..CodeViewInput::default()
        });
        assert!(html_preview.show_html_preview);
        assert!(html_preview.show_html_toolbar);
        assert!(html_preview.show_html_fullscreen);
        assert!(!html_preview.show_safe_mode_notice);

        let html_raw = resolve_code_view_state(CodeViewInput {
            file_size_bytes: Some(LARGE_TEXT_SAFE_MODE_BYTES + 1),
            is_html: true,
            html_view_mode: HtmlViewMode::Raw,
            fullscreen_requested: true,
        });
        assert!(!html_raw.show_html_preview);
        assert!(html_raw.show_html_toolbar);
        assert!(!html_raw.show_html_fullscreen);
        assert!(html_raw.show_safe_mode_notice);
    }

    #[test]
    fn html_keeps_its_surface_in_scopes_without_an_edit_session() {
        // Read-only resources own no edit session, yet the HTML toolbar and its rendered preview have to stay reachable there.
        assert!(renders_editor_surface(DocumentKind::Html, false));
        assert!(renders_editor_surface(DocumentKind::Html, true));
        // Every other kind draws its surface from the session that owns the
        // buffer, so without one they fall back to the read-only source views.
        assert!(!renders_editor_surface(DocumentKind::Text, false));
        assert!(!renders_editor_surface(DocumentKind::Prose, false));
        assert!(!renders_editor_surface(
            DocumentKind::Csv { delimiter: ',' },
            false
        ));
        assert!(renders_editor_surface(DocumentKind::Text, true));

        assert!(!DocumentKind::Html.editable(false, false, 1));
        assert!(DocumentKind::Html.editable(true, false, 1));
    }

    #[test]
    fn rope_buffer_tracks_unicode_selection_undo_and_dirty() {
        let mut buffer = TextBuffer::new("a日本語z", Some("r1".into()));
        buffer.replace_chars(1..4, "B").unwrap();
        assert_eq!(buffer.content(), "aBz");
        assert!(buffer.is_dirty());
        assert!(buffer.undo());
        assert_eq!(buffer.content(), "a日本語z");
        assert!(!buffer.is_dirty(), "undoing to the saved snapshot is clean");
        assert!(buffer.redo());
        assert_eq!(buffer.content(), "aBz");
    }

    #[test]
    fn clean_text_follows_the_disk() {
        let mut buffer = TextBuffer::new("one\n", None);
        assert_eq!(
            buffer.apply_external_change("two\n", Some("r2".into())),
            ExternalChange::Replaced
        );
        assert_eq!(buffer.content(), "two\n");
        assert!(!buffer.is_dirty());
    }

    #[test]
    fn a_read_of_what_was_saved_changes_nothing() {
        let mut buffer = TextBuffer::new("a", None);
        buffer.replace_all("ab");
        buffer.mark_saved(buffer.revision(), "ab", None);
        assert_eq!(
            buffer.apply_external_change("ab", None),
            ExternalChange::Unchanged
        );
        assert_eq!(buffer.content(), "ab");
    }

    #[test]
    fn an_external_change_merges_into_unsaved_edits() {
        let mut buffer = TextBuffer::new("alpha\nbeta\ngamma\n", None);
        buffer.replace_all("alpha\nbeta\ngamma\nmine\n");
        assert_eq!(
            buffer.apply_external_change("theirs\nalpha\nbeta\ngamma\n", None),
            ExternalChange::Merged
        );
        assert_eq!(buffer.content(), "theirs\nalpha\nbeta\ngamma\nmine\n");
        assert!(buffer.is_dirty(), "the merged text still has to be written");
    }

    #[test]
    fn an_external_change_identical_to_the_unsaved_edit_counts_as_saved() {
        let mut buffer = TextBuffer::new("a", None);
        buffer.replace_all("ab");
        assert_eq!(
            buffer.apply_external_change("ab", None),
            ExternalChange::Unchanged
        );
        assert!(!buffer.is_dirty());
    }

    #[test]
    fn autosave_fires_after_the_first_edit_not_the_last() {
        let mut buffer = TextBuffer::new("a", None);
        let mut autosave = AutosaveCoordinator::default();
        buffer.replace_all("ab");
        assert_eq!(autosave.on_edit(100), Some(2_100));
        buffer.replace_all("abc");
        assert_eq!(autosave.on_edit(1_600), None, "later edits keep the timer");
        assert_eq!(autosave.poll(2_099, &buffer), None);
        assert_eq!(autosave.poll(2_100, &buffer).unwrap().content, "abc");
        autosave.finish(2_150, Ok(None), &mut buffer);
        assert!(!buffer.is_dirty());
    }

    #[test]
    fn autosave_writes_only_when_the_text_differs_from_the_saved_text() {
        let mut buffer = TextBuffer::new("a", None);
        let mut autosave = AutosaveCoordinator::default();
        buffer.replace_all("ab");
        autosave.on_edit(0);
        buffer.replace_all("a");
        assert_eq!(autosave.poll(2_000, &buffer), None);
    }

    #[test]
    fn a_save_during_a_write_queues_one_follow_up_with_the_latest_text() {
        let mut buffer = TextBuffer::new("a", None);
        let mut autosave = AutosaveCoordinator::default();
        buffer.replace_all("ab");
        assert_eq!(autosave.save_now(&buffer).unwrap().content, "ab");

        buffer.replace_all("abc");
        assert_eq!(autosave.save_now(&buffer), None);
        assert!(autosave.finish(300, Ok(None), &mut buffer));
        assert!(buffer.is_dirty());
        assert_eq!(autosave.poll(300, &buffer).unwrap().content, "abc");
        autosave.finish(400, Ok(None), &mut buffer);
        assert!(!buffer.is_dirty());
    }

    #[test]
    fn a_failed_write_stays_unsaved_until_the_next_edit_retries_it() {
        let mut buffer = TextBuffer::new("a", None);
        let mut autosave = AutosaveCoordinator::default();
        buffer.replace_all("ab");
        autosave.save_now(&buffer).unwrap();
        autosave.finish(100, Err("disk full".into()), &mut buffer);
        assert_eq!(autosave.last_error(), Some("disk full"));
        assert!(buffer.is_dirty());
        assert_eq!(autosave.poll(100_000, &buffer), None, "no silent retry");

        buffer.replace_all("abc");
        let due = autosave.on_edit(200).unwrap();
        assert_eq!(autosave.poll(due, &buffer).unwrap().content, "abc");
        autosave.finish(due, Ok(None), &mut buffer);
        assert_eq!(autosave.last_error(), None);
    }

    #[test]
    fn find_wraps_and_csv_round_trips_original_line_endings_and_quotes() {
        let mut find = FindModel::default();
        find.update("one two one", "one", true);
        assert_eq!(find.matches(), &[0..3, 8..11]);
        assert_eq!(find.next_match(), Some(&(8..11)));
        assert_eq!(find.next_match(), Some(&(0..3)));

        let source = "name,note\r\nA,\"line 1\nline 2\"\r\n";
        let csv = CsvGrid::parse(source, ',');
        assert_eq!(csv.column_count, 2);
        assert_eq!(csv.rows[1][1], "line 1\nline 2");
        assert_eq!(csv.serialize(), source);

        let mut grid = CsvGrid::parse("a,b\n1,2", ',');
        grid.write_block(1, 1, &[vec!["x".into(), "y".into()], vec!["z".into()]]);
        assert_eq!(grid.column_count, 3);
        assert_eq!(grid.rows.len(), 3);
        assert_eq!(grid.selected_tsv((1, 1), (2, 2)), "x\ty\nz\t");
        grid.add_row(None);
        grid.add_column(Some(1));
        assert!(grid.delete_row(0));
        assert!(grid.delete_column(0));
        assert_eq!(grid.column_count, 3);
    }

    #[test]
    fn csv_structural_deletes_share_the_document_undo_and_redo_history() {
        let source = "name,role\nAda,engineer\nLin,designer\n";
        let mut buffer = TextBuffer::new(source, Some("r1".into()));

        let mut grid = CsvGrid::parse(&buffer.content(), ',');
        assert!(grid.delete_row(1));
        let without_row = grid.serialize();
        buffer.replace_all(&without_row);
        assert_eq!(buffer.content(), "name,role\nLin,designer\n");
        assert!(buffer.undo());
        assert_eq!(buffer.content(), source);
        assert!(buffer.redo());
        assert_eq!(buffer.content(), without_row);

        let mut grid = CsvGrid::parse(&buffer.content(), ',');
        assert!(grid.delete_column(1));
        let without_column = grid.serialize();
        buffer.replace_all(&without_column);
        assert_eq!(buffer.content(), "name\nLin\n");
        assert!(buffer.undo());
        assert_eq!(buffer.content(), without_row);
        assert!(buffer.redo());
        assert_eq!(buffer.content(), without_column);
    }

    #[test]
    fn markdown_commands_preserve_selection_and_transform_complete_lines() {
        assert_eq!(
            apply_markdown_command("hello", 0..5, MarkdownCommand::Bold),
            Some(MarkdownEdit {
                content: "**hello**".into(),
                selection: 2..7,
            })
        );
        assert_eq!(
            apply_markdown_command("a\nb\nc", 2..3, MarkdownCommand::TaskList),
            Some(MarkdownEdit {
                content: "a\n- [ ] b\nc".into(),
                selection: 2..9,
            })
        );
    }

    #[test]
    fn frontmatter_properties_round_trip_types_and_preserve_body() {
        let source = "---\ntitle: Hello\nenabled: true\ncount: 42\ntags:\n  - rust\n  - gpui\n---\n\n# Body\n";
        let mut document = FrontmatterDocument::parse(source);
        assert_eq!(document.body, "\n# Body\n");
        assert_eq!(
            document.properties.get("tags"),
            Some(&FrontmatterValue::ScalarList(vec![
                serde_yaml::Value::String("rust".into()),
                serde_yaml::Value::String("gpui".into())
            ]))
        );
        assert!(document.set_property_text("enabled", "false"));
        assert!(document.insert_property("author".into()));
        assert!(document.set_property_text("author", "Ada"));
        let combined = document.combine();
        let reparsed = FrontmatterDocument::parse(&combined);
        assert_eq!(reparsed.body, "\n# Body\n");
        assert_eq!(
            reparsed.properties.get("enabled"),
            Some(&FrontmatterValue::Boolean(false))
        );
        assert_eq!(
            reparsed.properties.get("author"),
            Some(&FrontmatterValue::String("Ada".into()))
        );
    }

    #[test]
    fn frontmatter_body_edits_preserve_original_yaml_verbatim() {
        let source =
            "---\n# keep this comment\nzeta: last\nalpha:\n  nested: value\n---\nold body\n";
        let mut document = FrontmatterDocument::parse(source);
        document.body = "new body\n".into();
        assert_eq!(
            document.combine(),
            "---\n# keep this comment\nzeta: last\nalpha:\n  nested: value\n---\nnew body\n"
        );
    }

    #[test]
    fn structured_frontmatter_is_read_only_and_scalar_lists_keep_types() {
        let source = "---\nservice:\n  host: example.com\nports: [80, 443]\nmixed:\n  - name: api\n---\nbody\n";
        let mut document = FrontmatterDocument::parse(source);
        assert!(matches!(
            document.properties.get("service"),
            Some(FrontmatterValue::Nested(serde_yaml::Value::Mapping(_)))
        ));
        assert!(matches!(
            document.properties.get("mixed"),
            Some(FrontmatterValue::Nested(serde_yaml::Value::Sequence(_)))
        ));
        assert!(!document.properties["service"].is_editable());
        assert!(!document.set_property_text("service", "flattened"));
        assert!(document.set_property_text("ports", "3000, 3001"));
        let reparsed = FrontmatterDocument::parse(&document.combine());
        assert!(matches!(
            &reparsed.properties["ports"],
            FrontmatterValue::ScalarList(values)
                if values.iter().all(|value| matches!(value, serde_yaml::Value::Number(_)))
        ));
    }

    #[test]
    fn invalid_and_empty_frontmatter_survive_body_edits() {
        let mut invalid = FrontmatterDocument::parse("---\nbroken: [\n---\nold\n");
        assert!(invalid.parse_error.is_some());
        invalid.body = "new\n".into();
        assert_eq!(invalid.combine(), "---\nbroken: [\n---\nnew\n");

        let mut empty = FrontmatterDocument::parse("---\n\n---\nold\n");
        assert!(empty.properties.is_empty());
        empty.body = "new\n".into();
        assert_eq!(empty.combine(), "---\n\n---\nnew\n");
    }

    #[test]
    fn property_edits_only_rewrite_the_target_yaml_entry() {
        let source = "---\n# document comment\nzeta: last\n# keep before alpha\nalpha:\n  nested: value\ntags:\n- one\n- two\nenabled: true # old value\n# keep after enabled\ntail: final\n---\nbody\n";
        let mut document = FrontmatterDocument::parse(source);
        assert!(document.set_property_text("enabled", "false"));
        assert!(document.insert_property("author".into()));
        assert!(document.set_property_text("author", "Ada"));

        assert_eq!(
            document.combine(),
            "---\n# document comment\nzeta: last\n# keep before alpha\nalpha:\n  nested: value\ntags:\n- one\n- two\nenabled: false\n# keep after enabled\ntail: final\nauthor: Ada\n---\nbody\n"
        );
    }
    #[test]
    fn property_edits_keep_number_type_and_sequence_frontmatter_is_quiet() {
        assert_eq!(
            FrontmatterValue::Number("12".into()).with_edited_text("oops"),
            FrontmatterValue::Number("0".into())
        );
        let sequence = FrontmatterDocument::parse("---\n- a\n- b\n---\nBody");
        assert!(sequence.properties.is_empty());
        assert_eq!(sequence.parse_error, None);
        assert_eq!(sequence.body, "Body");
        let alternate = "---\nname: test\n...\nBody";
        assert_eq!(FrontmatterDocument::parse(alternate).body, alternate);
    }

    #[test]
    fn property_types_convert_without_parsing_strings_as_numbers() {
        let text = FrontmatterValue::String("42".into());
        assert_eq!(
            text.convert_to(PropertyType::Number, "2026-11-08"),
            FrontmatterValue::Number("0".into())
        );
        assert_eq!(
            text.convert_to(PropertyType::Checkbox, "2026-11-08"),
            FrontmatterValue::Boolean(true)
        );
        assert_eq!(
            text.convert_to(PropertyType::Tags, "2026-11-08").display(),
            "42"
        );
        assert_eq!(
            text.convert_to(PropertyType::Date, "2026-11-08"),
            FrontmatterValue::Date("2026-11-08".into())
        );
    }
}
