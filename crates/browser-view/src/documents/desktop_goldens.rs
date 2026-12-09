//! Desktop documents compared byte for byte against templates in
//! `testdata/desktop-documents`, written from the builders before they moved
//! here. A template names each embedded bundle with a marker instead of
//! carrying its megabytes; [`expand`] substitutes the bundle source in the
//! encoding the document embeds it in.

use super::*;

const BUNDLES: [(&str, &str); 6] = [
    ("codemirror.js", include_str!("../../assets/codemirror.js")),
    (
        "codemirror.css",
        include_str!("../../assets/codemirror.css"),
    ),
    ("excalidraw.js", include_str!("../../assets/excalidraw.js")),
    (
        "excalidraw.css",
        include_str!("../../assets/excalidraw.css"),
    ),
    ("pdf.js", include_str!("../../assets/pdf.js")),
    ("pdf-worker.js", include_str!("../../assets/pdf-worker.js")),
];

/// Every encoding a bundle appears in: raw in a `<script>` or `<style>`, a
/// JSON string in a JSON script element, and either of those inside a
/// whole page that a navigation script carries as a JSON string.
fn encodings(source: &str) -> [(&'static str, String); 4] {
    let unquote = |json: String| json[1..json.len() - 1].to_owned();
    let json_element = json_script_data_escape(&serde_json::to_string(source).unwrap());
    [
        ("raw", source.to_owned()),
        (
            "raw-in-json",
            unquote(serde_json::to_string(source).unwrap()),
        ),
        ("json-element", json_element.clone()),
        (
            "json-element-in-json",
            unquote(serde_json::to_string(&json_element).unwrap()),
        ),
    ]
}

fn marker(encoding: &str, name: &str) -> String {
    format!("@@bundle:{encoding}:{name}@@")
}

fn expand(template: &str) -> String {
    let mut document = template.to_owned();
    for (name, source) in BUNDLES {
        for (encoding, text) in encodings(source) {
            document = document.replace(&marker(encoding, name), &text);
        }
    }
    document
}

/// Panics at the first differing byte, showing the surroundings instead
/// of megabytes of bundle.
fn assert_identical(name: &str, actual: &str, expected: &str) {
    if actual == expected {
        return;
    }
    let at = actual
        .bytes()
        .zip(expected.bytes())
        .position(|(a, b)| a != b)
        .unwrap_or(actual.len().min(expected.len()));
    let context = |text: &str| {
        let start = text.floor_char_boundary(at.saturating_sub(80));
        let end = text.ceil_char_boundary((at + 80).min(text.len()));
        text[start..end].to_owned()
    };
    panic!(
        "{name}: documents differ at byte {at} (lengths {} and {})\nactual:   {:?}\nexpected: {:?}",
        actual.len(),
        expected.len(),
        context(actual),
        context(expected)
    );
}

const EDITOR_CONFIG: &str = r#"{"content":"</script>","filePath":"src/main.rs"}"#;
const CSV_CONFIG: &str = r#"{"content":"name\nAlpha","csv":true,"dark":true}"#;
const DOCUMENT_EDITOR_CONFIG: &str =
    r#"{"content":"</script>","documentUrl":"http://x/doc.html","dark":true}"#;

fn documents() -> Vec<(&'static str, String)> {
    vec![
        (
            "code-editor.html",
            code_editor_html(AssetSource::Inline, EDITOR_CONFIG),
        ),
        (
            "csv-editor.html",
            code_editor_html(AssetSource::Inline, CSV_CONFIG),
        ),
        (
            "excalidraw.html",
            drawing_html(
                AssetSource::Inline,
                r#"{"type":"excalidraw","elements":[],"label":"</script>"}"#,
            ),
        ),
        (
            "pdf-en.html",
            media_html(
                AssetSource::Inline,
                NativeContentKind::Pdf,
                "http://x/a.pdf?_r=1",
            ),
        ),
        (
            "pdf-ja.html",
            media_html(
                AssetSource::Inline,
                NativeContentKind::Pdf,
                "http://x/a.pdf?_locale=ja",
            ),
        ),
        (
            "video.html",
            media_html(
                AssetSource::Inline,
                NativeContentKind::Video,
                "http://x/a?b=1&c=2\"",
            ),
        ),
        ("audio.html", audio_html("http://x/a.mp3?b=1&c=2\"")),
        (
            "editor-document.js",
            editor_document_script(AssetSource::Inline, DOCUMENT_EDITOR_CONFIG),
        ),
        (
            "audio-document.js",
            media_document_script(
                AssetSource::Inline,
                NativeContentKind::Audio,
                "http://x/a.mp3",
            ),
        ),
        (
            "pdf-document.js",
            media_document_script(
                AssetSource::Inline,
                NativeContentKind::Pdf,
                "http://x/a.pdf?_locale=ja",
            ),
        ),
        (
            "video-document.js",
            media_document_script(
                AssetSource::Inline,
                NativeContentKind::Video,
                "http://x/a.mp4",
            ),
        ),
        (
            "offline-html.html",
            isolated_html_document("<p>offline</p>"),
        ),
        ("workspace-focus.js", WORKSPACE_FOCUS_SCRIPT.to_owned()),
    ]
}

macro_rules! goldens {
    ($($name:literal),* $(,)?) => {
        [$(($name, include_str!(concat!("../../testdata/desktop-documents/", $name)))),*]
    };
}

const GOLDENS: [(&str, &str); 13] = goldens![
    "code-editor.html",
    "csv-editor.html",
    "excalidraw.html",
    "pdf-en.html",
    "pdf-ja.html",
    "video.html",
    "audio.html",
    "editor-document.js",
    "audio-document.js",
    "pdf-document.js",
    "video-document.js",
    "offline-html.html",
    "workspace-focus.js",
];

#[test]
fn desktop_documents_are_byte_identical_to_their_goldens() {
    let documents = documents();
    assert_eq!(
        documents.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        GOLDENS.iter().map(|(name, _)| *name).collect::<Vec<_>>()
    );
    for ((name, document), (_, template)) in documents.iter().zip(GOLDENS) {
        assert_identical(name, document, &expand(template));
    }
}
