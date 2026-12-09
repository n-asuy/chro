use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=src/i18n/en.json");
    println!("cargo:rerun-if-changed=src/i18n/ja.json");

    let en = read_catalog("src/i18n/en.json");
    let ja = read_catalog("src/i18n/ja.json");
    let en_keys = en.keys().cloned().collect::<BTreeSet<_>>();
    let ja_keys = ja.keys().cloned().collect::<BTreeSet<_>>();
    assert_eq!(
        en_keys, ja_keys,
        "English and Japanese translation keys must match exactly"
    );
    assert!(
        en.values()
            .chain(ja.values())
            .all(|value| !value.is_empty()),
        "translation values must not be empty"
    );

    let entries = en
        .keys()
        .map(|key| (variant_name(key), key.as_str()))
        .collect::<Vec<_>>();
    let variants = entries
        .iter()
        .map(|(variant, _)| variant)
        .collect::<BTreeSet<_>>();
    assert_eq!(
        variants.len(),
        entries.len(),
        "translation keys generated colliding Rust variants"
    );

    let mut generated = String::from(
        "// Generated from the pinned chro-orig locale fixtures. Do not edit.\n\
         #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]\n\
         pub enum TranslationKey {\n",
    );
    for (variant, _) in &entries {
        writeln!(generated, "    {variant},").unwrap();
    }
    generated.push_str("}\n\nimpl TranslationKey {\n");
    writeln!(
        generated,
        "    pub const ALL: [Self; {}] = [",
        entries.len()
    )
    .unwrap();
    for (variant, _) in &entries {
        writeln!(generated, "        Self::{variant},").unwrap();
    }
    generated.push_str(
        "    ];\n\n    pub const fn source_key(self) -> &'static str {\n        match self {\n",
    );
    for (variant, key) in &entries {
        writeln!(generated, "            Self::{variant} => {key:?},").unwrap();
    }
    generated.push_str("        }\n    }\n}\n\n");
    generated.push_str(
        "pub const fn original_text(locale: Locale, key: TranslationKey) -> &'static str {\n\
         match locale {\n\
             Locale::En => match key {\n",
    );
    write_language_match(&mut generated, &entries, &en);
    generated.push_str("            },\n            Locale::Ja => match key {\n");
    write_language_match(&mut generated, &entries, &ja);
    generated.push_str("            },\n        }\n}\n");

    let output =
        PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR is set")).join("i18n_catalog.rs");
    std::fs::write(output, generated).expect("write generated translation catalog");
}

fn read_catalog(path: &str) -> BTreeMap<String, String> {
    let source =
        std::fs::read_to_string(path).unwrap_or_else(|error| panic!("read {path}: {error}"));
    serde_json::from_str(&source).unwrap_or_else(|error| panic!("parse {path}: {error}"))
}

fn variant_name(key: &str) -> String {
    let mut output = String::with_capacity(key.len());
    let mut capitalize = true;
    for character in key.chars() {
        if !character.is_ascii_alphanumeric() {
            capitalize = true;
        } else if capitalize {
            output.push(character.to_ascii_uppercase());
            capitalize = false;
        } else {
            output.push(character);
        }
    }
    assert!(
        !output.is_empty(),
        "translation key must form an identifier"
    );
    output
}

fn write_language_match(
    generated: &mut String,
    entries: &[(String, &str)],
    catalog: &BTreeMap<String, String>,
) {
    for (variant, key) in entries {
        let value = catalog.get(*key).expect("catalog key checked above");
        writeln!(
            generated,
            "                TranslationKey::{variant} => {value:?},"
        )
        .unwrap();
    }
}
