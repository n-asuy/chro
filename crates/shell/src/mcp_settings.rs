//! Pure MCP configuration projection shared by the Settings controller and
//! its tests. The server returns a template plus the nested path that owns the
//! server map; users edit the complete document, while PUT sends only that map.

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{Map, Value};

pub fn document_for(response: &backend_protocol::McpConfigResponse) -> Result<String> {
    if response.parse_error.is_some()
        && !response.mcp_config.is_toml_config
        && response
            .raw_content
            .as_deref()
            .is_some_and(|raw| !raw.is_empty())
    {
        return Ok(response.raw_content.clone().unwrap_or_default());
    }
    let document = create_full_config(&response.mcp_config)?;
    serde_json::to_string_pretty(&document).context("format MCP configuration")
}

pub fn document_for_saved(response: &backend_protocol::McpConfigSaveResponse) -> Result<String> {
    let document = create_full_config(&response.mcp_config)?;
    serde_json::to_string_pretty(&document).context("format saved MCP configuration")
}

pub fn create_full_config(config: &backend_protocol::McpConfigPayload) -> Result<Value> {
    let mut document = config.template.clone();
    if !document.is_object() {
        document = Value::Object(Map::new());
    }
    if config.servers_path.is_empty() {
        return Ok(document);
    }
    insert_at_path(
        &mut document,
        &config.servers_path,
        Value::Object(config.servers.clone()),
    )?;
    Ok(document)
}

pub fn extract_servers(
    config: &backend_protocol::McpConfigPayload,
    content: &str,
) -> Result<Value> {
    let document: Value = serde_json::from_str(content).context("Invalid JSON")?;
    let mut current = &document;
    for segment in &config.servers_path {
        current = current
            .as_object()
            .and_then(|object| object.get(segment))
            .ok_or_else(|| {
                anyhow!(
                    "Missing required field at path: {}",
                    config.servers_path.join(".")
                )
            })?;
    }
    if !current.is_object() {
        bail!("Servers configuration must be an object");
    }
    Ok(current.clone())
}

pub fn localized_validation_error(error: &anyhow::Error, locale: ui_core::i18n::Locale) -> String {
    use ui_core::i18n::TranslationKey as T;
    if error.chain().any(|cause| cause.is::<serde_json::Error>()) {
        locale.original_text(T::McpJsonSyntaxError).into()
    } else {
        format!("{}: {error}", locale.original_text(T::McpJsonParseFailure))
    }
}

fn insert_at_path(root: &mut Value, path: &[String], value: Value) -> Result<()> {
    let Some((last, parents)) = path.split_last() else {
        return Ok(());
    };
    let mut current = root;
    for segment in parents {
        let object = current
            .as_object_mut()
            .ok_or_else(|| anyhow!("MCP template root must be an object"))?;
        current = object
            .entry(segment.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if !current.is_object() {
            *current = Value::Object(Map::new());
        }
    }
    current
        .as_object_mut()
        .ok_or_else(|| anyhow!("MCP template path must be an object"))?
        .insert(last.clone(), value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> backend_protocol::McpConfigPayload {
        backend_protocol::McpConfigPayload {
            servers: serde_json::from_value(serde_json::json!({
                "docs": {"command": "docs-mcp"}
            }))
            .unwrap(),
            servers_path: vec!["tools".into(), "mcp".into()],
            template: serde_json::json!({"model": "gpt-5", "tools": {}}),
            is_toml_config: false,
        }
    }

    #[test]
    fn full_document_round_trips_only_the_nested_server_map() {
        let config = config();
        let document = create_full_config(&config).unwrap();
        assert_eq!(document["model"], "gpt-5");
        assert_eq!(document["tools"]["mcp"]["docs"]["command"], "docs-mcp");
        let edited = serde_json::to_string_pretty(&serde_json::json!({
            "model": "gpt-5",
            "tools": {"mcp": {"docs": {"command": "next", "args": ["--stdio"]}}}
        }))
        .unwrap();
        assert_eq!(
            extract_servers(&config, &edited).unwrap(),
            serde_json::json!({"docs": {"command": "next", "args": ["--stdio"]}})
        );
    }

    #[test]
    fn validation_distinguishes_json_path_and_object_errors() {
        let config = config();
        assert!(extract_servers(&config, "{")
            .unwrap_err()
            .to_string()
            .contains("Invalid JSON"));
        assert!(extract_servers(&config, r#"{"tools":{}}"#)
            .unwrap_err()
            .to_string()
            .contains("Missing required field"));
        assert!(extract_servers(&config, r#"{"tools":{"mcp":[]}}"#)
            .unwrap_err()
            .to_string()
            .contains("must be an object"));
    }
}
