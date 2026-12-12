use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::NoContent;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CbasePropertyType {
    Text,
    Number,
    Checkbox,
    Date,
    Select,
    MultiSelect,
    Url,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CbaseProperty {
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    #[serde(rename = "type")]
    pub property_type: CbasePropertyType,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub default: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub options: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterOperator {
    #[serde(rename = "=")]
    Eq,
    #[serde(rename = "!=")]
    Ne,
    #[serde(rename = "<")]
    Lt,
    #[serde(rename = ">")]
    Gt,
    #[serde(rename = "<=")]
    Le,
    #[serde(rename = ">=")]
    Ge,
    #[serde(rename = "contains")]
    Contains,
    #[serde(rename = "not_contains")]
    NotContains,
    #[serde(rename = "starts_with")]
    StartsWith,
    #[serde(rename = "ends_with")]
    EndsWith,
    #[serde(rename = "is_empty")]
    IsEmpty,
    #[serde(rename = "is_not_empty")]
    IsNotEmpty,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CbaseFilterCondition {
    pub property: String,
    pub op: FilterOperator,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub value: Option<Value>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum CbaseFilter {
    And { and: Vec<CbaseFilter> },
    Or { or: Vec<CbaseFilter> },
    Not { not: Box<CbaseFilter> },
    Condition(CbaseFilterCondition),
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SortDirection {
    Asc,
    Desc,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CbaseSort {
    pub by: String,
    pub dir: SortDirection,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct CbaseTableView {
    pub columns: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub column_widths: Option<IndexMap<String, f64>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub row_height: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CbaseView {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub view_type: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub default: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub filters: Option<Vec<CbaseFilter>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sort: Option<Vec<CbaseSort>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub limit: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub table: Option<CbaseTableView>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CbaseTemplate {
    pub folder: String,
    pub filename: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub frontmatter: Option<IndexMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub body: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CbaseDataset {
    pub include: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub exclude: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CbaseDefinition {
    pub version: i64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub description: Option<String>,
    pub dataset: CbaseDataset,
    pub properties: IndexMap<String, CbaseProperty>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub filters: Option<Vec<CbaseFilter>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sort: Option<Vec<CbaseSort>>,
    pub views: Vec<CbaseView>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub template: Option<CbaseTemplate>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CbaseRow {
    pub file_path: String,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub modified_at: Option<String>,
    pub values: IndexMap<String, Value>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CbaseViewResult {
    pub view: CbaseView,
    pub rows: Vec<CbaseRow>,
    pub total_count: i64,
    #[serde(default)]
    pub page_offset: i64,
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CbaseDocument {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub definition: Option<CbaseDefinition>,
    pub properties: IndexMap<String, CbaseProperty>,
    pub views: Vec<CbaseViewResult>,
    pub is_query_language: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parse_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CbaseQueryRequest {
    pub content: String,
    #[serde(default)]
    pub base_path: Option<String>,
    #[serde(default)]
    pub view_id: Option<String>,
    #[serde(default)]
    pub offset: Option<usize>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PersistInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<String>,
    pub base_path: String,
    pub definition: CbaseDefinition,
    pub properties: IndexMap<String, CbaseProperty>,
    #[serde(default)]
    pub view_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CbasePersistResponse {
    #[serde(default)]
    pub revision: Option<String>,
    pub content: String,
    pub document: CbaseDocument,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SetPropertyRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<String>,
    pub file_path: String,
    pub key: String,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetPropertyResponse(pub NoContent);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_document_uses_camel_case_but_definition_stays_schema_shaped() {
        let value = serde_json::to_value(CbaseDocument {
            definition: None,
            properties: IndexMap::new(),
            views: Vec::new(),
            is_query_language: true,
            parse_error: None,
        })
        .unwrap();
        assert_eq!(value["isQueryLanguage"], true);
        assert!(value.get("parseError").is_none());

        let query = serde_json::to_value(CbaseQueryRequest {
            content: "views: []".into(),
            base_path: Some("notes.cbase".into()),
            view_id: None,
            offset: Some(0),
            limit: Some(250),
        })
        .unwrap();
        assert_eq!(query["basePath"], "notes.cbase");
    }
}
