use parser::code_syntax::{SyntaxDocument, SyntaxMode, SyntaxTag};

pub(super) fn compressed_tables_keep_the_existing_script_reference_tokens() {
    syntax_tables::ensure_linked();
    let golden: serde_json::Value =
        serde_json::from_str(include_str!("../script-reference.json")).unwrap();
    let source = golden["source"].as_str().unwrap();
    let document = SyntaxDocument::parse(source, SyntaxMode::Code("typescript".into())).unwrap();
    let actual: Vec<_> = document
        .tokens
        .iter()
        .filter(|token| token.tag != SyntaxTag::Plain)
        .map(|token| {
            serde_json::json!({
                "start": token.range.start,
                "end": token.range.end,
                "tag": format!("{:?}", token.tag),
            })
        })
        .collect();
    assert_eq!(serde_json::Value::Array(actual), golden["tokens"]);
}

pub(super) fn compressed_nginx_keeps_comments_numbers_and_utf8_ranges() {
    syntax_tables::ensure_linked();
    let source = "# 日本語\nserver { listen 80; location / { proxy_pass http://localhost; } }\n";
    let document = SyntaxDocument::parse(source, SyntaxMode::Code("nginx".into())).unwrap();
    assert!(document
        .tokens
        .iter()
        .any(|token| token.tag == SyntaxTag::Comment));
    assert!(document
        .tokens
        .iter()
        .any(|token| token.tag == SyntaxTag::Number));
    assert!(document
        .tokens
        .iter()
        .all(|token| source.get(token.range.clone()).is_some()));
}

pub(super) fn cmake_aliases_preserve_function_and_comment_captures() {
    for name in ["CMake", "cmake"] {
        let document = SyntaxDocument::parse(
            super::support::APPLICATION_SOURCE,
            SyntaxMode::Code(name.into()),
        )
        .unwrap_or_else(|error| panic!("{name}: {error}"));
        let actual: Vec<_> = document
            .tokens
            .iter()
            .map(|token| (token.range.clone(), token.tag))
            .collect();
        assert_eq!(
            actual,
            [
                (16..23, SyntaxTag::Definition),
                (82..88, SyntaxTag::Comment)
            ],
            "{name}: CMake query captures"
        );
        assert_eq!(&super::support::APPLICATION_SOURCE[16..23], "comment");
        assert_eq!(&super::support::APPLICATION_SOURCE[82..88], "# note");
    }
}
