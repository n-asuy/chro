//! File-type icons for file trees, search results and source-control change
//! lists (matching `crates/shell/src/file_type_icons.rs`).
//!
//! Formats with a published logo show that monochrome SVG tinted with the
//! format's brand colour (or the body text colour when the published mark is
//! black); every other file shows a muted outline icon.
use gpui::{prelude::*, px, rgb, svg, AnyElement, Hsla};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tint {
    Brand(u32),
    Text,
    Muted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileTypeIcon {
    pub asset_path: &'static str,
    pub tint: Tint,
}

const fn mark(asset_path: &'static str, tint: Tint) -> FileTypeIcon {
    FileTypeIcon { asset_path, tint }
}

const GENERIC: FileTypeIcon = mark("lucide/file.svg", Tint::Muted);

fn is_lock_file(name: &str) -> bool {
    name.ends_with(".lock") || matches!(name, "package-lock.json" | "pnpm-lock.yaml")
}

pub fn for_path(path: &str) -> FileTypeIcon {
    let name = path
        .rsplit('/')
        .find(|segment| !segment.is_empty())
        .unwrap_or(path)
        .to_ascii_lowercase();
    if is_lock_file(&name) {
        return mark("lucide/lock.svg", Tint::Muted);
    }
    let Some((_, extension)) = name.rsplit_once('.') else {
        return GENERIC;
    };
    match extension {
        "ts" | "tsx" | "mts" | "cts" => mark("file-type/typescript.svg", Tint::Brand(0x3178C6)),
        "js" | "jsx" | "mjs" | "cjs" => mark("file-type/javascript.svg", Tint::Brand(0xF7DF1E)),
        "rs" => mark("file-type/rust.svg", Tint::Text),
        "py" => mark("file-type/python.svg", Tint::Brand(0x3776AB)),
        "go" => mark("file-type/go.svg", Tint::Brand(0x00ADD8)),
        "swift" => mark("file-type/swift.svg", Tint::Brand(0xF05138)),
        "html" | "htm" => mark("file-type/html5.svg", Tint::Brand(0xE34F26)),
        "css" => mark("file-type/css.svg", Tint::Brand(0x663399)),
        "md" | "markdown" | "mdx" => mark("file-type/markdown.svg", Tint::Text),
        "json" | "jsonc" | "json5" => mark("file-type/json.svg", Tint::Text),
        "toml" => mark("file-type/toml.svg", Tint::Brand(0x9C4121)),
        "yaml" | "yml" => mark("file-type/yaml.svg", Tint::Brand(0xCB171E)),
        "sh" | "bash" | "zsh" => mark("file-type/gnubash.svg", Tint::Brand(0x4EAA25)),
        "sql" | "sqlite" | "db" => mark("lucide/database.svg", Tint::Muted),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "ico" | "avif" | "bmp" => {
            mark("lucide/image.svg", Tint::Muted)
        }
        _ => GENERIC,
    }
}

pub fn render(path: &str, size: f32, text: Hsla, muted: Hsla) -> AnyElement {
    let icon = for_path(path);
    let color: Hsla = match icon.tint {
        Tint::Brand(hex) => rgb(hex).into(),
        Tint::Text => text,
        Tint::Muted => muted,
    };
    svg()
        .path(icon.asset_path)
        .size(px(size))
        .flex_none()
        .text_color(color)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Assets;
    use gpui::AssetSource;

    #[test]
    fn every_file_type_mark_is_embedded_and_tinted() {
        let sample_paths = [
            "apps/web/src/index.tsx",
            "scripts/build.mjs",
            "crates/app/src/main.rs",
            "scripts/release.py",
            "cmd/main.go",
            "Tests/AppTests.swift",
            "docs/index.HTML",
            "styles/app.css",
            "README.md",
            "tsconfig.json",
            "Cargo.toml",
            ".github/workflows/ci.yml",
            "scripts/testflight.sh",
            "Cargo.lock",
            "package-lock.json",
            "db.sqlite",
            "icon.png",
            "Makefile",
        ];
        for path in sample_paths {
            let icon = for_path(path);
            let bytes = Assets.load(icon.asset_path).unwrap();
            assert!(
                bytes.is_some_and(|b| b.starts_with(b"<svg")),
                "{path} -> {}",
                icon.asset_path
            );
        }
        assert_eq!(for_path("Cargo.lock"), mark("lucide/lock.svg", Tint::Muted));
        assert_eq!(for_path("src/main.rs").tint, Tint::Text);
    }
}
