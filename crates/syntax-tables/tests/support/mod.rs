use parser::code_syntax::{SyntaxDocument, SyntaxMode, CODE_LANGUAGES};
use serde_json::{json, Value};

pub const APPLICATION_SOURCE: &str = "// 日本語\n/* comment */\nfn greet(name: string) { return 42; }\nlet x = \"hello\";\n# note\nSELECT id FROM users WHERE n = 3;\n";

pub fn inputs() -> Vec<Value> {
    serde_json::from_str(include_str!("../inputs.json")).expect("checked-in corpus inputs")
}

pub fn snapshot() -> Value {
    syntax_tables::ensure_linked();
    let mut highlighter = arborium::Highlighter::new();
    parser::code_syntax::register_nginx_grammar(&highlighter).expect("native nginx grammar");
    let native: Vec<_> = inputs()
        .into_iter()
        .map(|row| {
            let language = row["language"].as_str().expect("language name");
            let source = row["source"].as_str().expect("sample source");
            let result = highlighter
                .highlight(language, source)
                .map_err(|e| e.to_string());
            json!({"language":language,"result":result})
        })
        .collect();
    let source = APPLICATION_SOURCE;
    let mut application = Vec::new();
    for language in CODE_LANGUAGES {
        for name in std::iter::once(language.name).chain(language.aliases.iter().copied()) {
            let result = SyntaxDocument::parse(source, SyntaxMode::Code(name.to_owned()))
                .map(|doc| {
                    doc.tokens.into_iter().map(|token| json!({
                        "start":token.range.start,"end":token.range.end,"tag":format!("{:?}",token.tag)
                    })).collect::<Vec<_>>()
                })
                .map_err(|e| e.to_string());
            application.push(json!({"language":name,"result":result}));
        }
    }
    json!({"native":native,"application":application})
}
