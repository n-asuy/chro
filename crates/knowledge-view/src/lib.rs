//! Framework-independent cbase document, table and editing state.
//!
//! Parsing, indexing, filtering and persistence stay server-owned. This crate
//! ports the pinned renderer's cache, paging, optimistic overlay and typed-cell
//! behavior so the GPUI view can remain a projection of deterministic state.

use std::cmp::Ordering;
use std::collections::{HashMap, VecDeque};

use backend_protocol::{
    CbaseDataset, CbaseDocument, CbaseProperty, CbasePropertyType, CbaseRow, CbaseView, ProjectId,
};
use chrono::{DateTime, Datelike, Days, NaiveDate};
use serde_json::Value;

pub const CBASE_PAGE_SIZE: usize = 250;
pub const CBASE_REFRESH_SETTLE_MS: u64 = 250;
pub const MAX_CACHE_ENTRIES: usize = 4;
pub const MAX_CACHED_ROWS: usize = 2_000;
pub const DEFAULT_COLUMN_WIDTH: f64 = 180.0;
pub const MIN_COLUMN_WIDTH: f64 = 96.0;
pub const MIN_ROW_HEIGHT: f64 = 24.0;
pub const MAX_ROW_HEIGHT: f64 = 200.0;

const DEFAULT_COLUMN_KEYS: [&str; 3] = ["file.path", "file.name", "file.mtime"];
const OVERLAY_SEPARATOR: char = '\0';

#[derive(Clone, Debug, PartialEq)]
pub struct CbaseTableColumn {
    pub property_id: String,
    pub label: String,
    pub property_type: CbasePropertyType,
    pub width: Option<f64>,
}

pub fn get_column_label(
    property_id: &str,
    properties: &indexmap::IndexMap<String, CbaseProperty>,
) -> String {
    properties.get(property_id).map_or_else(
        || property_id.to_owned(),
        |property| {
            property
                .label
                .clone()
                .unwrap_or_else(|| property.key.clone())
        },
    )
}

pub fn resolve_property_value(
    row: &CbaseRow,
    property_id: &str,
    properties: &indexmap::IndexMap<String, CbaseProperty>,
) -> Option<Value> {
    let property = properties.get(property_id)?;
    let value = match property.key.as_str() {
        "file.path" => Value::String(row.file_path.clone()),
        "file.name" => Value::String(row.display_name.clone()),
        "file.folder" => {
            let normalized = row.file_path.replace('\\', "/");
            Value::String(
                normalized
                    .rsplit_once('/')
                    .map_or_else(String::new, |(folder, _)| folder.to_owned()),
            )
        }
        "file.mtime" | "file.modified" | "file.modifiedAt" => row
            .modified_at
            .clone()
            .map(Value::String)
            .unwrap_or(Value::Null),
        "file.ext" => {
            let normalized = row.file_path.replace('\\', "/");
            Value::String(
                normalized
                    .rsplit_once('.')
                    .map_or_else(String::new, |(_, extension)| extension.to_owned()),
            )
        }
        key => row.values.get(key).cloned().unwrap_or(Value::Null),
    };
    Some(value)
}

pub fn is_empty_value(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(value)) => value.trim().is_empty(),
        Some(Value::Array(value)) => value.is_empty(),
        Some(_) => false,
    }
}

fn comparable_number(value: &Value) -> f64 {
    match value {
        Value::Number(value) => value.as_f64().unwrap_or(0.0),
        Value::Bool(value) => u8::from(*value) as f64,
        Value::String(value) => value.parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn comparable_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(value) => value.clone(),
        Value::Array(values) => values
            .iter()
            .map(format_property_value)
            .collect::<Vec<_>>()
            .join(", "),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::Object(_) => value.to_string(),
    }
}

pub fn compare_property_values(left: Option<&Value>, right: Option<&Value>) -> Ordering {
    match (is_empty_value(left), is_empty_value(right)) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Less,
        (false, true) => return Ordering::Greater,
        (false, false) => {}
    }
    let (Some(left), Some(right)) = (left, right) else {
        return Ordering::Equal;
    };
    if left.is_number() || right.is_number() {
        return comparable_number(left)
            .partial_cmp(&comparable_number(right))
            .unwrap_or(Ordering::Equal);
    }
    if let (Some(left), Some(right)) = (left.as_bool(), right.as_bool()) {
        return left.cmp(&right);
    }
    comparable_string(left).cmp(&comparable_string(right))
}

pub fn format_property_value(value: &Value) -> String {
    match value {
        Value::Null => "—".into(),
        Value::String(value) if value.is_empty() => "—".into(),
        Value::String(value) => value.clone(),
        Value::Number(value) => value.to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Array(values) if values.is_empty() => "—".into(),
        Value::Array(values) => values
            .iter()
            .map(|value| match value {
                Value::String(value) => value.clone(),
                _ => comparable_string(value),
            })
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(_) => value.to_string(),
    }
}

fn default_column_ids(properties: &indexmap::IndexMap<String, CbaseProperty>) -> Vec<String> {
    let mut ids = Vec::new();
    for key in DEFAULT_COLUMN_KEYS {
        if let Some((id, _)) = properties.iter().find(|(_, property)| property.key == key) {
            ids.push(id.clone());
        }
    }
    if ids.is_empty() {
        properties.keys().cloned().collect()
    } else {
        ids
    }
}

pub fn resolve_table_columns(
    view: &CbaseView,
    properties: &indexmap::IndexMap<String, CbaseProperty>,
) -> Vec<CbaseTableColumn> {
    let source = view
        .table
        .as_ref()
        .filter(|table| !table.columns.is_empty())
        .map_or_else(
            || default_column_ids(properties),
            |table| table.columns.clone(),
        );
    source
        .into_iter()
        .map(|property_id| {
            let property = properties.get(&property_id);
            CbaseTableColumn {
                label: get_column_label(&property_id, properties),
                property_type: property
                    .map(|property| property.property_type)
                    .unwrap_or(CbasePropertyType::Text),
                width: view
                    .table
                    .as_ref()
                    .and_then(|table| table.column_widths.as_ref())
                    .and_then(|widths| widths.get(&property_id).copied()),
                property_id,
            }
        })
        .collect()
}

#[derive(Clone, Debug)]
struct CommonGlob(String);

impl CommonGlob {
    fn compile(pattern: &str) -> Option<Self> {
        (!pattern
            .chars()
            .any(|character| "[]{}()!+@".contains(character)))
        .then(|| Self(pattern.to_owned()))
    }

    fn matches(&self, path: &str) -> bool {
        fn visit(
            pattern: &[u8],
            path: &[u8],
            pattern_index: usize,
            path_index: usize,
            memo: &mut HashMap<(usize, usize), bool>,
        ) -> bool {
            if let Some(result) = memo.get(&(pattern_index, path_index)) {
                return *result;
            }
            let result = if pattern_index == pattern.len() {
                path_index == path.len()
            } else if pattern[pattern_index] == b'*'
                && pattern.get(pattern_index + 1) == Some(&b'*')
            {
                let mut next = pattern_index + 2;
                if pattern.get(next) == Some(&b'/') {
                    next += 1;
                    visit(pattern, path, next, path_index, memo)
                        || (path_index < path.len()
                            && visit(pattern, path, pattern_index, path_index + 1, memo))
                } else {
                    visit(pattern, path, next, path_index, memo)
                        || (path_index < path.len()
                            && visit(pattern, path, pattern_index, path_index + 1, memo))
                }
            } else if pattern[pattern_index] == b'*' {
                visit(pattern, path, pattern_index + 1, path_index, memo)
                    || (path_index < path.len()
                        && path[path_index] != b'/'
                        && visit(pattern, path, pattern_index, path_index + 1, memo))
            } else if pattern[pattern_index] == b'?' {
                path_index < path.len()
                    && path[path_index] != b'/'
                    && visit(pattern, path, pattern_index + 1, path_index + 1, memo)
            } else {
                path.get(path_index) == pattern.get(pattern_index)
                    && visit(pattern, path, pattern_index + 1, path_index + 1, memo)
            };
            memo.insert((pattern_index, path_index), result);
            result
        }
        visit(
            self.0.as_bytes(),
            path.as_bytes(),
            0,
            0,
            &mut HashMap::new(),
        )
    }
}

#[derive(Clone, Debug)]
pub struct DatasetPathFilter {
    include: Vec<Option<CommonGlob>>,
    exclude: Vec<Option<CommonGlob>>,
}

impl DatasetPathFilter {
    pub fn new(dataset: Option<&CbaseDataset>) -> Self {
        let default_include = vec!["**/*.md".to_owned()];
        let include = dataset
            .map(|dataset| &dataset.include)
            .filter(|include| !include.is_empty())
            .unwrap_or(&default_include)
            .iter()
            .map(|glob| CommonGlob::compile(glob))
            .collect();
        let exclude = dataset
            .and_then(|dataset| dataset.exclude.as_ref())
            .into_iter()
            .flatten()
            .map(|glob| CommonGlob::compile(glob))
            .collect();
        Self { include, exclude }
    }

    pub fn matches(&self, path: &str) -> bool {
        let normalized = path.replace('\\', "/");
        let normalized = normalized.trim_start_matches('/');
        let included = self.include.iter().any(|matcher| {
            matcher
                .as_ref()
                .is_none_or(|matcher| matcher.matches(normalized))
        });
        included
            && !self.exclude.iter().any(|matcher| {
                matcher
                    .as_ref()
                    .is_some_and(|matcher| matcher.matches(normalized))
            })
    }
}

/// Exact refresh work caused by one coalesced repository invalidation.
///
/// The cbase definition file and the files selected by its dataset are two
/// independent sources: changing the former reloads the definition, while
/// changing the latter reruns the query. A reconnect/resync invalidates both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CbaseInvalidationImpact {
    pub source_changed: bool,
    pub dataset_changed: bool,
}

pub fn classify_cbase_invalidation(
    base_path: &str,
    dataset: Option<&CbaseDataset>,
    paths: Option<&[String]>,
) -> CbaseInvalidationImpact {
    let Some(paths) = paths else {
        return CbaseInvalidationImpact {
            source_changed: true,
            dataset_changed: true,
        };
    };
    let base_path = base_path.replace('\\', "/");
    let base_path = base_path.trim_start_matches('/');
    let filter = DatasetPathFilter::new(dataset);
    let mut impact = CbaseInvalidationImpact::default();
    for path in paths {
        let normalized = path.replace('\\', "/");
        let normalized = normalized.trim_start_matches('/');
        if normalized == base_path {
            impact.source_changed = true;
        } else if filter.matches(normalized) {
            impact.dataset_changed = true;
        }
        if impact.source_changed && impact.dataset_changed {
            break;
        }
    }
    impact
}

pub type PropertyOverlay = HashMap<String, Value>;

pub fn overlay_key(file_path: &str, frontmatter_key: &str) -> String {
    format!("{file_path}{OVERLAY_SEPARATOR}{frontmatter_key}")
}

fn split_overlay_key(key: &str) -> (&str, &str) {
    key.split_once(OVERLAY_SEPARATOR).unwrap_or((key, ""))
}

pub fn apply_overlay(rows: &[CbaseRow], overlay: &PropertyOverlay) -> Vec<CbaseRow> {
    if overlay.is_empty() {
        return rows.to_vec();
    }
    rows.iter()
        .map(|row| {
            let mut next = None;
            for (key, value) in overlay {
                let (file_path, frontmatter_key) = split_overlay_key(key);
                if file_path != row.file_path {
                    continue;
                }
                let values = next.get_or_insert_with(|| row.values.clone());
                if value.is_null() {
                    values.shift_remove(frontmatter_key);
                } else {
                    values.insert(frontmatter_key.to_owned(), value.clone());
                }
            }
            next.map_or_else(
                || row.clone(),
                |values| CbaseRow {
                    values,
                    ..row.clone()
                },
            )
        })
        .collect()
}

pub fn settle_overlay(rows: &[CbaseRow], overlay: &PropertyOverlay) -> PropertyOverlay {
    if overlay.is_empty() {
        return overlay.clone();
    }
    let by_path = rows
        .iter()
        .map(|row| (row.file_path.as_str(), row))
        .collect::<HashMap<_, _>>();
    overlay
        .iter()
        .filter(|(key, value)| {
            let (file_path, frontmatter_key) = split_overlay_key(key);
            by_path.get(file_path).is_some_and(|row| {
                row.values.get(frontmatter_key).unwrap_or(&Value::Null) != *value
            })
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn parse_date(value: &Value) -> Option<NaiveDate> {
    let value = value.as_str()?;
    NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .ok()
        .or_else(|| {
            DateTime::parse_from_rfc3339(value)
                .ok()
                .map(|date| date.date_naive())
        })
}

pub fn format_date_label(value: &Value, current_year: i32) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let date = parse_date(value)?;
    let label = format!("{} {}", MONTHS[date.month0() as usize], date.day());
    if date.year() == current_year {
        Some(label)
    } else {
        Some(format!("{label}, {}", date.year()))
    }
}

pub fn to_date_input_value(value: &Value) -> String {
    parse_date(value)
        .map(|date| date.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

/// Month shown by the cbase date editor. Invalid or empty values intentionally
/// fall back to the local current date, matching a native `input[type=date]`.
pub fn date_picker_month(value: &Value, today: NaiveDate) -> NaiveDate {
    parse_date(value)
        .unwrap_or(today)
        .with_day(1)
        .expect("every calendar month has a first day")
}

pub fn shift_date_picker_month(month: NaiveDate, delta: i32) -> NaiveDate {
    let absolute_month = month.year() * 12 + month.month0() as i32 + delta;
    let year = absolute_month.div_euclid(12);
    let month = absolute_month.rem_euclid(12) as u32 + 1;
    NaiveDate::from_ymd_opt(year, month, 1).expect("shifted calendar month must be valid")
}

/// Stable six-week, Sunday-first calendar grid used by the portable date
/// picker. Empty cells belong to adjacent months and remain non-actionable.
pub fn date_picker_days(month: NaiveDate) -> Vec<Option<NaiveDate>> {
    let month = month
        .with_day(1)
        .expect("every calendar month has a first day");
    let next_month = shift_date_picker_month(month, 1);
    let day_count = next_month.signed_duration_since(month).num_days() as usize;
    let leading = month.weekday().num_days_from_sunday() as usize;
    (0_usize..42)
        .map(|index| {
            let day_offset = index.checked_sub(leading)?;
            (day_offset < day_count)
                .then(|| month.checked_add_days(Days::new(day_offset as u64)))
                .flatten()
        })
        .collect()
}

pub fn derive_select_options(property: Option<&CbaseProperty>, rows: &[CbaseRow]) -> Vec<String> {
    let mut options = property
        .and_then(|property| property.options.clone())
        .unwrap_or_default();
    if let Some(property) = property {
        for row in rows {
            if let Some(value) = row
                .values
                .get(&property.key)
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
            {
                if !options.iter().any(|option| option == value) {
                    options.push(value.to_owned());
                }
            }
        }
    }
    options
}

pub fn is_editable_property(property: Option<&CbaseProperty>) -> bool {
    property.is_some_and(|property| !property.key.starts_with("file."))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellPosition {
    pub row: usize,
    pub column: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellNavigation {
    Up,
    Down,
    Left,
    Right,
    Tab,
}

pub fn move_cell_focus(
    position: CellPosition,
    navigation: CellNavigation,
    row_count: usize,
    column_count: usize,
) -> Option<CellPosition> {
    if row_count == 0 || column_count == 0 {
        return None;
    }
    let last_row = row_count - 1;
    let last_column = column_count - 1;
    Some(match navigation {
        CellNavigation::Up => CellPosition {
            row: position.row.saturating_sub(1),
            ..position
        },
        CellNavigation::Down => CellPosition {
            row: position.row.saturating_add(1).min(last_row),
            ..position
        },
        CellNavigation::Left => CellPosition {
            column: position.column.saturating_sub(1),
            ..position
        },
        CellNavigation::Right => CellPosition {
            column: position.column.saturating_add(1).min(last_column),
            ..position
        },
        CellNavigation::Tab if position.column >= last_column && position.row < last_row => {
            CellPosition {
                row: position.row + 1,
                column: 0,
            }
        }
        CellNavigation::Tab => CellPosition {
            column: position.column.saturating_add(1).min(last_column),
            ..position
        },
    })
}

pub fn dataset_folder(dataset: Option<&CbaseDataset>) -> String {
    let Some(first) = dataset.and_then(|dataset| dataset.include.first()) else {
        return String::new();
    };
    first
        .split('/')
        .take_while(|segment| {
            !segment.contains('*') && !segment.contains('?') && !segment.contains('.')
        })
        .collect::<Vec<_>>()
        .join("/")
}

pub fn next_untitled_path<'a>(folder: &str, existing: impl IntoIterator<Item = &'a str>) -> String {
    let existing = existing
        .into_iter()
        .collect::<std::collections::HashSet<_>>();
    let prefix = if folder.is_empty() {
        String::new()
    } else {
        format!("{folder}/")
    };
    for suffix in 0.. {
        let name = if suffix == 0 {
            "untitled".to_owned()
        } else {
            format!("untitled-{suffix}")
        };
        let candidate = format!("{prefix}{name}.md");
        if !existing.contains(candidate.as_str()) {
            return candidate;
        }
    }
    unreachable!("unbounded suffix search always returns")
}

pub fn new_note_content(
    view: &CbaseView,
    properties: &indexmap::IndexMap<String, CbaseProperty>,
) -> String {
    let keys = resolve_table_columns(view, properties)
        .into_iter()
        .filter_map(|column| properties.get(&column.property_id))
        .filter(|property| is_editable_property(Some(property)))
        .map(|property| property.key.as_str())
        .collect::<Vec<_>>();
    if keys.is_empty() {
        String::new()
    } else {
        format!(
            "---\n{}\n---\n",
            keys.iter()
                .map(|key| format!("{key}:"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    }
}

pub fn resolve_row_title(
    row: &CbaseRow,
    first_column_property_id: Option<&str>,
    properties: &indexmap::IndexMap<String, CbaseProperty>,
) -> String {
    first_column_property_id
        .and_then(|property_id| resolve_property_value(row, property_id, properties))
        .and_then(|value| value.as_str().map(str::to_owned))
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| row.display_name.clone())
}

pub fn coerce_cell_text(property_type: CbasePropertyType, text: &str) -> Value {
    match property_type {
        CbasePropertyType::Number => {
            let text = text.trim();
            if text.is_empty() {
                Value::Null
            } else {
                text.parse::<f64>()
                    .ok()
                    .and_then(serde_json::Number::from_f64)
                    .map(Value::Number)
                    .unwrap_or(Value::Null)
            }
        }
        CbasePropertyType::MultiSelect => {
            let values = text
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| Value::String(value.to_owned()))
                .collect::<Vec<_>>();
            if values.is_empty() {
                Value::Null
            } else {
                Value::Array(values)
            }
        }
        _ if text.is_empty() => Value::Null,
        _ => Value::String(text.to_owned()),
    }
}

pub fn merge_document_page(current: Option<&CbaseDocument>, page: CbaseDocument) -> CbaseDocument {
    let Some(incoming) = page.views.first() else {
        return page;
    };
    if incoming.page_offset == 0 {
        return page;
    }
    let Some(existing) = current.and_then(|document| {
        document
            .views
            .iter()
            .find(|result| result.view.id == incoming.view.id)
    }) else {
        return page;
    };
    if incoming.page_offset as usize != existing.rows.len() {
        return page;
    }
    let mut merged = page;
    let incoming = &mut merged.views[0];
    let mut rows = existing.rows.clone();
    rows.append(&mut incoming.rows);
    incoming.rows = rows;
    incoming.page_offset = 0;
    merged
}

#[derive(Clone, Debug)]
struct CacheEntry {
    content: String,
    document: CbaseDocument,
    row_count: usize,
}

#[derive(Clone, Debug, Default)]
pub struct CbaseDocumentCache {
    entries: HashMap<(ProjectId, String), CacheEntry>,
    lru: VecDeque<(ProjectId, String)>,
    cached_rows: usize,
}

impl CbaseDocumentCache {
    pub fn get(
        &mut self,
        project_id: ProjectId,
        base_path: &str,
        content: &str,
    ) -> Option<CbaseDocument> {
        let key = (project_id, base_path.to_owned());
        let entry = self
            .entries
            .get(&key)
            .filter(|entry| entry.content == content)?;
        let document = entry.document.clone();
        self.touch(&key);
        Some(document)
    }

    pub fn insert(
        &mut self,
        project_id: ProjectId,
        base_path: impl Into<String>,
        content: impl Into<String>,
        document: CbaseDocument,
    ) {
        let key = (project_id, base_path.into());
        if let Some(existing) = self.entries.remove(&key) {
            self.cached_rows = self.cached_rows.saturating_sub(existing.row_count);
            self.lru.retain(|candidate| candidate != &key);
        }
        let row_count = document
            .views
            .iter()
            .map(|result| result.rows.len())
            .sum::<usize>();
        if row_count > MAX_CACHED_ROWS {
            return;
        }
        self.entries.insert(
            key.clone(),
            CacheEntry {
                content: content.into(),
                document,
                row_count,
            },
        );
        self.lru.push_back(key);
        self.cached_rows += row_count;
        while self.entries.len() > MAX_CACHE_ENTRIES || self.cached_rows > MAX_CACHED_ROWS {
            let Some(oldest) = self.lru.pop_front() else {
                break;
            };
            if let Some(entry) = self.entries.remove(&oldest) {
                self.cached_rows = self.cached_rows.saturating_sub(entry.row_count);
            }
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.lru.clear();
        self.cached_rows = 0;
    }

    fn touch(&mut self, key: &(ProjectId, String)) {
        self.lru.retain(|candidate| candidate != key);
        self.lru.push_back(key.clone());
    }
}

#[derive(Clone, Debug, Default)]
pub struct CbaseQueryState {
    pub document: Option<CbaseDocument>,
    pub active_view_id: Option<String>,
    pub overlay: PropertyOverlay,
    pub loading: bool,
    pub loading_more: bool,
    pub load_error: Option<String>,
    pub parse_error: Option<String>,
    pub editing: bool,
    generation: u64,
    pending_document: Option<(CbaseDocument, bool)>,
}

impl CbaseQueryState {
    pub fn begin_query(&mut self, silent: bool, append: bool) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        if append {
            self.loading_more = true;
        } else if !silent {
            self.loading = true;
            self.load_error = None;
        }
        self.generation
    }

    pub fn publish_query(
        &mut self,
        generation: u64,
        document: CbaseDocument,
        append: bool,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        self.loading = false;
        self.loading_more = false;
        if self.editing {
            self.pending_document = Some((document, append));
            return true;
        }
        self.apply_document(document, append);
        true
    }

    pub fn fail_query(&mut self, generation: u64, error: impl Into<String>) -> bool {
        if generation != self.generation {
            return false;
        }
        self.loading = false;
        self.loading_more = false;
        self.load_error = Some(error.into());
        true
    }

    pub fn set_editing(&mut self, editing: bool) {
        self.editing = editing;
        if !editing {
            if let Some((document, append)) = self.pending_document.take() {
                self.apply_document(document, append);
            }
        }
    }

    pub fn optimistic_property(&mut self, file_path: &str, key: &str, value: Value) {
        self.overlay.insert(overlay_key(file_path, key), value);
    }

    pub fn active_rows(&self) -> Vec<CbaseRow> {
        let rows = self
            .document
            .as_ref()
            .and_then(|document| {
                let active = self.active_view_id.as_deref();
                document
                    .views
                    .iter()
                    .find(|result| Some(result.view.id.as_str()) == active)
                    .or_else(|| document.views.first())
            })
            .map(|result| result.rows.as_slice())
            .unwrap_or_default();
        apply_overlay(rows, &self.overlay)
    }

    fn apply_document(&mut self, document: CbaseDocument, append: bool) {
        if let Some(error) = document.parse_error.clone() {
            self.parse_error = Some(error);
            self.document = None;
            return;
        }
        let document = if append {
            merge_document_page(self.document.as_ref(), document)
        } else {
            document
        };
        self.parse_error = None;
        let rows = document
            .views
            .iter()
            .flat_map(|result| result.rows.iter().cloned())
            .collect::<Vec<_>>();
        self.overlay = settle_overlay(&rows, &self.overlay);
        let available = document
            .definition
            .as_ref()
            .map(|definition| definition.views.as_slice())
            .unwrap_or_default();
        if self
            .active_view_id
            .as_ref()
            .is_none_or(|active| !available.iter().any(|view| &view.id == active))
        {
            self.active_view_id = document
                .views
                .first()
                .map(|result| result.view.id.clone())
                .or_else(|| {
                    available
                        .iter()
                        .find(|view| view.default == Some(true))
                        .or_else(|| available.first())
                        .map(|view| view.id.clone())
                });
        }
        self.document = Some(document);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use backend_protocol::{CbaseDefinition, CbaseTableView, CbaseViewResult};
    use indexmap::IndexMap;
    use uuid::Uuid;

    fn property(key: &str, property_type: CbasePropertyType) -> CbaseProperty {
        CbaseProperty {
            key: key.into(),
            label: None,
            property_type,
            required: None,
            default: None,
            options: None,
        }
    }

    fn row(path: &str, values: &[(&str, Value)]) -> CbaseRow {
        CbaseRow {
            file_path: path.into(),
            display_name: path
                .rsplit('/')
                .next()
                .unwrap_or(path)
                .trim_end_matches(".md")
                .into(),
            modified_at: None,
            values: values
                .iter()
                .map(|(key, value)| ((*key).into(), value.clone()))
                .collect(),
        }
    }

    fn view(id: &str) -> CbaseView {
        CbaseView {
            id: id.into(),
            name: id.into(),
            view_type: "table".into(),
            default: None,
            filters: None,
            sort: None,
            limit: None,
            table: None,
        }
    }

    fn document(name: &str, rows: Vec<CbaseRow>, offset: i64) -> CbaseDocument {
        let view = view("main");
        CbaseDocument {
            definition: Some(CbaseDefinition {
                version: 1,
                name: name.into(),
                description: None,
                dataset: CbaseDataset {
                    include: vec!["**/*.md".into()],
                    exclude: None,
                },
                properties: IndexMap::new(),
                filters: None,
                sort: None,
                views: vec![view.clone()],
                template: None,
            }),
            properties: IndexMap::new(),
            views: vec![CbaseViewResult {
                view,
                total_count: rows.len() as i64,
                rows,
                page_offset: offset,
                has_more: false,
            }],
            is_query_language: false,
            parse_error: None,
        }
    }

    #[test]
    fn resolves_frontmatter_and_every_file_builtin() {
        let properties = [
            ("title".into(), property("title", CbasePropertyType::Text)),
            (
                "name".into(),
                property("file.name", CbasePropertyType::Text),
            ),
            (
                "path".into(),
                property("file.path", CbasePropertyType::Text),
            ),
            (
                "folder".into(),
                property("file.folder", CbasePropertyType::Text),
            ),
            (
                "mtime".into(),
                property("file.mtime", CbasePropertyType::Date),
            ),
            ("ext".into(), property("file.ext", CbasePropertyType::Text)),
        ]
        .into_iter()
        .collect();
        let mut row = row(
            "tasks/today.md",
            &[("title", Value::String("Today".into()))],
        );
        row.modified_at = Some("2026-03-18T12:00:00Z".into());
        assert_eq!(
            resolve_property_value(&row, "title", &properties),
            Some(Value::String("Today".into()))
        );
        assert_eq!(
            resolve_property_value(&row, "name", &properties),
            Some(Value::String("today".into()))
        );
        assert_eq!(
            resolve_property_value(&row, "folder", &properties),
            Some(Value::String("tasks".into()))
        );
        assert_eq!(
            resolve_property_value(&row, "ext", &properties),
            Some(Value::String("md".into()))
        );
    }

    #[test]
    fn common_recursive_globs_are_exact_and_uncommon_include_is_conservative() {
        let filter = DatasetPathFilter::new(Some(&CbaseDataset {
            include: vec!["tasks/**/*.md".into()],
            exclude: Some(vec!["tasks/archive/**".into()]),
        }));
        assert!(filter.matches("tasks/today.md"));
        assert!(filter.matches("tasks/nested/tomorrow.md"));
        assert!(!filter.matches("tasks/archive/old.md"));
        assert!(!filter.matches("notes/other.md"));
        assert!(!filter.matches("tasks/image.png"));

        let conservative = DatasetPathFilter::new(Some(&CbaseDataset {
            include: vec!["{tasks,notes}/**/*.md".into()],
            exclude: None,
        }));
        assert!(conservative.matches("anything.bin"));
    }

    #[test]
    fn explicit_columns_overlay_settlement_and_cell_navigation_match_baseline() {
        let properties = [
            (
                "p_title".into(),
                CbaseProperty {
                    label: Some("Title".into()),
                    ..property("title", CbasePropertyType::Text)
                },
            ),
            (
                "p_priority".into(),
                property("priority", CbasePropertyType::Number),
            ),
        ]
        .into_iter()
        .collect();
        let mut view = view("v");
        view.table = Some(CbaseTableView {
            columns: vec!["p_title".into(), "p_priority".into()],
            column_widths: Some([("p_title".into(), 320.0)].into_iter().collect()),
            row_height: None,
        });
        let columns = resolve_table_columns(&view, &properties);
        assert_eq!(columns[0].label, "Title");
        assert_eq!(columns[0].width, Some(320.0));

        let rows = vec![row("a.md", &[("status", Value::String("todo".into()))])];
        let overlay = [(overlay_key("a.md", "status"), Value::String("doing".into()))]
            .into_iter()
            .collect();
        assert_eq!(apply_overlay(&rows, &overlay)[0].values["status"], "doing");
        assert_eq!(settle_overlay(&rows, &overlay), overlay);
        let fresh = vec![row("a.md", &[("status", Value::String("doing".into()))])];
        assert!(settle_overlay(&fresh, &overlay).is_empty());
        assert_eq!(
            move_cell_focus(
                CellPosition { row: 0, column: 2 },
                CellNavigation::Tab,
                3,
                3
            ),
            Some(CellPosition { row: 1, column: 0 })
        );
    }

    #[test]
    fn date_select_new_note_and_cell_coercion_helpers_match_baseline() {
        assert_eq!(
            format_date_label(&Value::String("2026-07-22".into()), 2026).as_deref(),
            Some("Jul 22")
        );
        assert_eq!(
            format_date_label(&Value::String("2025-01-05".into()), 2026).as_deref(),
            Some("Jan 5, 2025")
        );
        assert_eq!(to_date_input_value(&Value::String("garbage".into())), "");
        let july = date_picker_month(
            &Value::String("2026-07-22".into()),
            NaiveDate::from_ymd_opt(2024, 1, 3).unwrap(),
        );
        assert_eq!(july, NaiveDate::from_ymd_opt(2026, 7, 1).unwrap());
        assert_eq!(
            shift_date_picker_month(july, -7),
            NaiveDate::from_ymd_opt(2025, 12, 1).unwrap()
        );
        let days = date_picker_days(july);
        assert_eq!(days.len(), 42);
        assert_eq!(days[3], Some(july));
        assert_eq!(days[33], NaiveDate::from_ymd_opt(2026, 7, 31));
        assert!(days[34..].iter().all(Option::is_none));
        assert_eq!(
            dataset_folder(Some(&CbaseDataset {
                include: vec!["tasks/**/*.md".into()],
                exclude: None
            })),
            "tasks"
        );
        assert_eq!(
            next_untitled_path("tasks", ["tasks/untitled.md", "tasks/untitled-1.md"]),
            "tasks/untitled-2.md"
        );
        assert_eq!(
            coerce_cell_text(CbasePropertyType::MultiSelect, "a, b"),
            serde_json::json!(["a", "b"])
        );
        assert_eq!(
            coerce_cell_text(CbasePropertyType::Number, "invalid"),
            Value::Null
        );
    }

    #[test]
    fn cache_is_content_exact_entry_and_row_bounded_and_true_lru() {
        let project = ProjectId::from_uuid(Uuid::new_v4());
        let mut cache = CbaseDocumentCache::default();
        for index in 0..4 {
            cache.insert(
                project,
                format!("{index}.cbase"),
                "content",
                document(&index.to_string(), Vec::new(), 0),
            );
        }
        assert!(cache.get(project, "0.cbase", "content").is_some());
        assert!(cache.get(project, "0.cbase", "stale").is_none());
        cache.insert(project, "4.cbase", "content", document("4", Vec::new(), 0));
        assert!(cache.get(project, "0.cbase", "content").is_some());
        assert!(cache.get(project, "1.cbase", "content").is_none());

        cache.clear();
        let first_rows = (0..1_100)
            .map(|index| row(&format!("first/{index}.md"), &[]))
            .collect();
        let second_rows = (0..1_100)
            .map(|index| row(&format!("second/{index}.md"), &[]))
            .collect();
        cache.insert(
            project,
            "first.cbase",
            "first",
            document("first", first_rows, 0),
        );
        cache.insert(
            project,
            "second.cbase",
            "second",
            document("second", second_rows, 0),
        );
        assert!(cache.get(project, "first.cbase", "first").is_none());
        assert!(cache.get(project, "second.cbase", "second").is_some());

        let oversized_rows = (0..=MAX_CACHED_ROWS)
            .map(|index| row(&format!("oversized/{index}.md"), &[]))
            .collect();
        cache.insert(
            project,
            "oversized.cbase",
            "oversized",
            document("oversized", oversized_rows, 0),
        );
        assert!(cache.get(project, "oversized.cbase", "oversized").is_none());
    }

    #[test]
    fn invalidation_matrix_distinguishes_definition_dataset_exclusion_and_resync() {
        let dataset = CbaseDataset {
            include: vec!["notes/**/*.md".into()],
            exclude: Some(vec!["notes/archive/**".into()]),
        };
        let impact = |paths: Option<&[&str]>| {
            let paths = paths.map(|paths| {
                paths
                    .iter()
                    .map(|path| (*path).to_owned())
                    .collect::<Vec<_>>()
            });
            classify_cbase_invalidation("boards/tasks.cbase", Some(&dataset), paths.as_deref())
        };

        assert_eq!(
            impact(Some(&["/boards/tasks.cbase"])),
            CbaseInvalidationImpact {
                source_changed: true,
                dataset_changed: false,
            }
        );
        assert_eq!(
            impact(Some(&["notes/today.md"])),
            CbaseInvalidationImpact {
                source_changed: false,
                dataset_changed: true,
            }
        );
        assert_eq!(
            impact(Some(&["notes/archive/old.md", "assets/hero.png"])),
            CbaseInvalidationImpact::default()
        );
        assert_eq!(
            impact(Some(&["boards\\tasks.cbase", "notes/today.md"])),
            CbaseInvalidationImpact {
                source_changed: true,
                dataset_changed: true,
            }
        );
        assert_eq!(
            impact(None),
            CbaseInvalidationImpact {
                source_changed: true,
                dataset_changed: true,
            }
        );
    }

    #[test]
    fn query_generation_page_merge_and_edit_hold_prevent_stale_row_motion() {
        let mut state = CbaseQueryState::default();
        let stale = state.begin_query(false, false);
        let current = state.begin_query(false, false);
        assert!(!state.publish_query(
            stale,
            document("stale", vec![row("stale.md", &[])], 0),
            false
        ));
        assert!(state.publish_query(
            current,
            document("current", vec![row("a.md", &[])], 0),
            false
        ));
        assert_eq!(state.active_rows()[0].file_path, "a.md");

        state.set_editing(true);
        let refresh = state.begin_query(true, false);
        assert!(state.publish_query(refresh, document("fresh", vec![row("b.md", &[])], 0), false));
        assert_eq!(state.active_rows()[0].file_path, "a.md");
        state.set_editing(false);
        assert_eq!(state.active_rows()[0].file_path, "b.md");

        let page = state.begin_query(true, true);
        assert!(state.publish_query(page, document("fresh", vec![row("c.md", &[])], 1), true));
        assert_eq!(
            state
                .active_rows()
                .iter()
                .map(|row| row.file_path.as_str())
                .collect::<Vec<_>>(),
            ["b.md", "c.md"]
        );
    }
}

#[cfg(test)]
mod surface_tests {
    use super::*;
    #[test]
    fn header_sort_starts_dates_descending_and_never_clears_on_repeated_click() {
        let first = next_header_sort(None, "created", CbasePropertyType::Date);
        assert_eq!(first.dir, backend_protocol::SortDirection::Desc);
        let second = next_header_sort(Some(&first), "created", CbasePropertyType::Date);
        assert_eq!(second.dir, backend_protocol::SortDirection::Asc);
        assert_eq!(
            next_header_sort(Some(&second), "created", CbasePropertyType::Date).dir,
            backend_protocol::SortDirection::Desc
        );
        assert_eq!(
            next_header_sort(None, "name", CbasePropertyType::Text).dir,
            backend_protocol::SortDirection::Asc
        );
    }
}

/// A header toggles its current direction; a newly chosen date starts newest first.
pub fn next_header_sort(
    current: Option<&backend_protocol::CbaseSort>,
    by: &str,
    kind: CbasePropertyType,
) -> backend_protocol::CbaseSort {
    use backend_protocol::SortDirection::{Asc, Desc};
    let dir = match current.filter(|sort| sort.by == by) {
        Some(sort) if sort.dir == Asc => Desc,
        Some(_) => Asc,
        None if kind == CbasePropertyType::Date => Desc,
        None => Asc,
    };
    backend_protocol::CbaseSort { by: by.into(), dir }
}
