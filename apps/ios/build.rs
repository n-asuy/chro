//! Embeds the app's glyphs and records the chro release it is built from.
//!
//! - `assets/lucide/<name>.svg` becomes `LUCIDE` (`lucide/<name>.svg` in the
//!   GPUI asset source).
//! - `assets/session-icons/<name>.svg` and the SVG marks of `assets/brand`
//!   become `GLYPHS` (`session-icon/<name>.svg`, `brand/<name>.svg`).
//! - `CHRO_RELEASE_VERSION` is the desktop package's version
//!   (`apps/desktop/Cargo.toml`): the phone ships with the desktop release, so
//!   its version chip, release notes and feedback name that release.
use std::{env, fs, path::Path};

fn main() {
    embed_simulator_entitlements();
    record_release_version();
    let mut lucide = String::from("pub(crate) static LUCIDE: &[(&str, &[u8])] = &[\n");
    for name in svg_names("assets/lucide") {
        lucide.push_str(&format!(
            "    ({name:?}, {}),\n",
            include_from_manifest(&format!("assets/lucide/{name}.svg"))
        ));
    }
    lucide.push_str("];\n");
    write_out("lucide.rs", &lucide);

    let mut glyphs = String::from("pub(crate) static GLYPHS: &[(&str, &[u8])] = &[\n");
    for (dir, prefix) in [
        ("assets/session-icons", "session-icon"),
        ("assets/brand", "brand"),
        ("assets/file-types", "file-type"),
    ] {
        for name in svg_names(dir) {
            glyphs.push_str(&format!(
                "    (\"{prefix}/{name}.svg\", {}),\n",
                include_from_manifest(&format!("{dir}/{name}.svg"))
            ));
        }
    }
    glyphs.push_str("];\n");
    write_out("glyphs.rs", &glyphs);
}

/// The stems of the `.svg` files directly in `dir` (relative to the manifest
/// directory, where build scripts run), sorted.
fn svg_names(dir: &str) -> Vec<String> {
    println!("cargo:rerun-if-changed={dir}");
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{dir} is readable: {e}"))
        .filter_map(|entry| {
            let path = entry.expect("readable directory entry").path();
            if path.extension()? != "svg" {
                return None;
            }
            path.file_stem()?.to_str().map(str::to_owned)
        })
        .collect();
    names.sort();
    names
}

/// An `include_bytes!` of a manifest-relative file. The generated table names
/// the file through `CARGO_MANIFEST_DIR` at compile time, so it stays valid
/// when the same build output is compiled from a checkout at another path.
fn include_from_manifest(path: &str) -> String {
    format!("include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/\", {path:?}))")
}

fn write_out(file: &str, contents: &str) {
    let out = Path::new(&env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join(file);
    fs::write(out, contents).expect("the table writes");
}

/// Exports `CHRO_RELEASE_VERSION`: the one explicit `version` of the
/// desktop manifest's `[package]` table. Workspace inheritance or any other
/// form fails the build rather than naming the wrong release.
fn record_release_version() {
    let manifest = "../desktop/Cargo.toml";
    println!("cargo:rerun-if-changed={manifest}");
    let text = fs::read_to_string(manifest).unwrap_or_else(|e| panic!("{manifest}: {e}"));
    let version = release_version(&text).unwrap_or_else(|e| panic!("{manifest}: {e}"));
    println!("cargo:rustc-env=CHRO_RELEASE_VERSION={version}");
}

fn release_version(manifest: &str) -> Result<String, String> {
    let mut in_package = false;
    let mut versions = Vec::new();
    for line in manifest.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        let Some(value) = in_package
            .then(|| line.strip_prefix("version"))
            .flatten()
            .and_then(|rest| rest.trim_start().strip_prefix('='))
        else {
            continue;
        };
        let value = value.trim();
        let version = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .filter(|v| {
                let core = v.split(['-', '+']).next().unwrap_or_default();
                let parts: Vec<&str> = core.split('.').collect();
                parts.len() == 3
                    && parts
                        .iter()
                        .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            })
            .ok_or_else(|| {
                format!("package.version must be an explicit semantic version, not {value}")
            })?;
        versions.push(version.to_owned());
    }
    match versions.as_slice() {
        [version] => Ok(version.clone()),
        _ => Err(format!(
            "expected one explicit package.version, found {}",
            versions.len()
        )),
    }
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
