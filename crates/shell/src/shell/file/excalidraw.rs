use std::collections::{HashMap, HashSet};

use super::super::ExcalidrawAssetUpload;

pub(in crate::shell) fn empty_excalidraw_document() -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "type": "excalidraw",
        "version": 2,
        "source": "chro",
        "elements": [],
        "appState": {
            "viewBackgroundColor": "#ffffff",
            "gridSize": null
        },
        "files": {},
        "fileRefs": {}
    }))
    .expect("the empty Excalidraw document is serializable")
}

pub(in crate::shell) fn is_excalidraw_document(content: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(content)
        .ok()
        .and_then(|value| {
            value
                .get("type")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .is_some_and(|kind| kind == "excalidraw")
}

pub(in crate::shell) fn normalized_excalidraw_document(content: &str) -> String {
    if is_excalidraw_document(content) {
        content.to_string()
    } else {
        empty_excalidraw_document()
    }
}

pub(in crate::shell) fn parse_excalidraw_ipc_document(message: &str) -> Option<String> {
    let message = serde_json::from_str::<serde_json::Value>(message).ok()?;
    if message.get("type")?.as_str()? != "excalidraw-change" {
        return None;
    }
    let document = message.get("document")?.as_str()?;
    if document.len() > 32 * 1024 * 1024 || !is_excalidraw_document(document) {
        return None;
    }
    Some(document.to_string())
}

pub(in crate::shell) fn excalidraw_file_refs(content: &str) -> HashMap<String, (String, String)> {
    serde_json::from_str::<serde_json::Value>(content)
        .ok()
        .and_then(|document| document.get("fileRefs").cloned())
        .and_then(|refs| refs.as_object().cloned())
        .into_iter()
        .flatten()
        .filter_map(|(id, reference)| {
            let path = reference.get("path")?.as_str()?.to_string();
            let mime_type = reference.get("mimeType")?.as_str()?.to_string();
            Some((id, (path, mime_type)))
        })
        .collect()
}

/// Images embedded in the document when it was opened.
pub(in crate::shell) fn excalidraw_embedded_file_ids(content: &str) -> HashSet<String> {
    serde_json::from_str::<serde_json::Value>(content)
        .ok()
        .and_then(|document| document.get("files").cloned())
        .and_then(|files| files.as_object().cloned())
        .into_iter()
        .flatten()
        .map(|(id, _)| id)
        .collect()
}

/// Whether an image moves into a sidecar file: only one added in this editing
/// session, at most once. Images embedded by whoever authored the file stay
/// inline so opening a drawing never rewrites its storage format.
pub(in crate::shell) fn excalidraw_moves_to_sidecar(
    file_id: &str,
    file_refs: &serde_json::Map<String, serde_json::Value>,
    embedded_at_load: &HashSet<String>,
    upload_in_flight: bool,
) -> bool {
    !file_refs.contains_key(file_id) && !embedded_at_load.contains(file_id) && !upload_in_flight
}

pub(in crate::shell) fn settled_excalidraw_asset_document(
    content: &str,
    upload: &ExcalidrawAssetUpload,
    succeeded: bool,
) -> Option<String> {
    let mut document = serde_json::from_str::<serde_json::Value>(content).ok()?;
    let root = document.as_object_mut()?;
    let refs = root
        .entry("fileRefs")
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()))
        .as_object_mut()?;
    if succeeded {
        refs.insert(
            upload.file_id.clone(),
            serde_json::json!({
                "path": upload.relative_path,
                "mimeType": upload.mime_type,
            }),
        );
        if let Some(files) = root
            .get_mut("files")
            .and_then(serde_json::Value::as_object_mut)
        {
            files.remove(&upload.file_id);
        }
    } else if refs
        .get(&upload.file_id)
        .and_then(|reference| reference.get("path"))
        .and_then(serde_json::Value::as_str)
        == Some(upload.relative_path.as_str())
    {
        refs.remove(&upload.file_id);
    }
    serde_json::to_string_pretty(&document).ok()
}

pub(in crate::shell) fn image_extension_for_mime(mime_type: &str) -> &'static str {
    match mime_type {
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/svg+xml" => "svg",
        "image/avif" => "avif",
        "image/bmp" => "bmp",
        _ => "png",
    }
}

pub(in crate::shell) fn decode_image_data_url(data_url: &str, mime_type: &str) -> Option<Vec<u8>> {
    let encoded = data_url.strip_prefix(&format!("data:{mime_type};base64,"))?;
    decode_base64(encoded)
}

pub(in crate::shell) fn decode_base64(encoded: &str) -> Option<Vec<u8>> {
    let bytes = encoded
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect::<Vec<_>>();
    let useful = bytes.iter().take_while(|byte| **byte != b'=').count();
    if useful % 4 == 1
        || bytes[useful..].iter().any(|byte| *byte != b'=')
        || bytes.len().saturating_sub(useful) > 2
    {
        return None;
    }
    let mut output = Vec::with_capacity(useful * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0u8;
    for byte in bytes.into_iter().take(useful) {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((buffer >> bits) as u8);
            buffer &= (1u32 << bits).saturating_sub(1);
        }
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs() -> serde_json::Map<String, serde_json::Value> {
        serde_json::json!({ "stored": { "path": "a.images/1.png", "mimeType": "image/png" } })
            .as_object()
            .unwrap()
            .clone()
    }

    #[test]
    fn selects_images_added_during_this_session() {
        assert!(excalidraw_moves_to_sidecar(
            "new",
            &refs(),
            &HashSet::new(),
            false
        ));
    }

    #[test]
    fn leaves_images_embedded_when_the_file_was_opened() {
        let embedded = excalidraw_embedded_file_ids(
            r#"{"type":"excalidraw","files":{"old":{"dataURL":"data:image/png;base64,AA"}}}"#,
        );
        assert!(!excalidraw_moves_to_sidecar(
            "old",
            &refs(),
            &embedded,
            false
        ));
    }

    #[test]
    fn skips_images_already_stored_by_reference() {
        assert!(!excalidraw_moves_to_sidecar(
            "stored",
            &refs(),
            &HashSet::new(),
            false
        ));
    }

    #[test]
    fn skips_images_whose_upload_is_in_progress() {
        assert!(!excalidraw_moves_to_sidecar(
            "new",
            &refs(),
            &HashSet::new(),
            true
        ));
    }
}
