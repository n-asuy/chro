//! Embeds the app's lucide glyphs: every `<name>.imageset/*.svg` of the asset
//! catalog becomes `lucide/<name>.svg` in the GPUI asset source.
use std::{env, fs, path::Path};

fn main() {
    embed_simulator_entitlements();
    let catalog = Path::new("ChroMobile/Resources/Assets.xcassets/Lucide");
    println!("cargo:rerun-if-changed={}", catalog.display());
    let mut entries: Vec<(String, String)> = Vec::new();
    for set in fs::read_dir(catalog).expect("the lucide catalog exists") {
        let set = set.expect("readable catalog entry").path();
        let Some(name) = set
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".imageset"))
        else {
            continue;
        };
        let svg = fs::read_dir(&set)
            .expect("readable image set")
            .filter_map(|f| f.ok().map(|f| f.path()))
            .find(|p| p.extension().is_some_and(|e| e == "svg"))
            .unwrap_or_else(|| panic!("{name} has no svg"));
        let absolute = fs::canonicalize(&svg).expect("the svg resolves");
        entries.push((name.to_owned(), absolute.display().to_string()));
    }
    entries.sort();
    let mut table = String::from("pub(crate) static LUCIDE: &[(&str, &[u8])] = &[\n");
    for (name, path) in &entries {
        table.push_str(&format!("    ({name:?}, include_bytes!({path:?})),\n"));
    }
    table.push_str("];\n");
    let out = Path::new(&env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("lucide.rs");
    fs::write(out, table).expect("the table writes");
    embed_glyph_catalogs();
}

/// The session icons and the brand marks drawn as tinted glyphs: every
/// `<name>.imageset/<name>.svg` of `SessionIcon` and `Brand` becomes
/// `session-icon/<name>.svg` and `brand/<name>.svg` (raster brand marks are
/// included where they are drawn).
fn embed_glyph_catalogs() {
    let mut table = String::from("pub(crate) static GLYPHS: &[(&str, &[u8])] = &[\n");
    for (catalog, prefix) in [("SessionIcon", "session-icon"), ("Brand", "brand")] {
        let dir = Path::new("ChroMobile/Resources/Assets.xcassets").join(catalog);
        println!("cargo:rerun-if-changed={}", dir.display());
        let mut entries: Vec<(String, String)> = Vec::new();
        for set in fs::read_dir(&dir).expect("the glyph catalog exists") {
            let set = set.expect("readable catalog entry").path();
            let Some(name) = set
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".imageset"))
            else {
                continue;
            };
            let Some(svg) = fs::read_dir(&set)
                .expect("readable image set")
                .filter_map(|f| f.ok().map(|f| f.path()))
                .find(|p| p.extension().is_some_and(|e| e == "svg"))
            else {
                continue;
            };
            let absolute = fs::canonicalize(&svg).expect("the svg resolves");
            entries.push((
                format!("{prefix}/{name}.svg"),
                absolute.display().to_string(),
            ));
        }
        entries.sort();
        for (key, path) in &entries {
            table.push_str(&format!("    ({key:?}, include_bytes!({path:?})),\n"));
        }
    }
    table.push_str("];\n");
    let out = Path::new(&env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("glyphs.rs");
    fs::write(out, table).expect("the table writes");
}

/// A simulator app carries its entitlements (the Keychain needs an
/// application identifier) in a `__TEXT,__entitlements` section of the
/// executable, as Xcode links it, and is then signed ad hoc.
fn embed_simulator_entitlements() {
    if env::var("TARGET").as_deref() != Ok("aarch64-apple-ios-sim") {
        return;
    }
    let plist = fs::canonicalize("bundle/simulator.entitlements").expect("the entitlements exist");
    println!("cargo:rerun-if-changed=bundle/simulator.entitlements");
    for arg in [
        "-sectcreate",
        "__TEXT",
        "__entitlements",
        &plist.display().to_string(),
    ] {
        println!("cargo:rustc-link-arg-bins={arg}");
    }
}
