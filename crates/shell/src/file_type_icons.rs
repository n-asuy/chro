//! File-type icons for file lists.
//!
//! A language or format with a published logo shows that mark (a monochrome
//! SVG tinted with the format's own colour); every other file shows a generic
//! outline icon in the muted text colour. The marks are vendored from Simple
//! Icons (see THIRD_PARTY_NOTICES.md).

use gpui::prelude::*;
use gpui::{px, rgb, svg, Rgba, Svg};

/// How an icon is coloured once rasterized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tint {
    /// The format's published colour, as `0xRRGGBB`.
    Brand(u32),
    /// The body text colour, for marks whose published colour is black.
    Text,
    /// The muted text colour, for generic outline icons.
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

const GENERIC: FileTypeIcon = mark("icons/file.svg", Tint::Muted);

/// Lock files are named by tool rather than by extension.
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
        return mark("icons/lock.svg", Tint::Muted);
    }
    let Some((_, extension)) = name.rsplit_once('.') else {
        return GENERIC;
    };
    match extension {
        "ts" | "tsx" | "mts" | "cts" => {
            mark("icons/file-types/typescript.svg", Tint::Brand(0x3178C6))
        }
        "js" | "jsx" | "mjs" | "cjs" => {
            mark("icons/file-types/javascript.svg", Tint::Brand(0xF7DF1E))
        }
        "rs" => mark("icons/file-types/rust.svg", Tint::Text),
        "py" => mark("icons/file-types/python.svg", Tint::Brand(0x3776AB)),
        "go" => mark("icons/file-types/go.svg", Tint::Brand(0x00ADD8)),
        "swift" => mark("icons/file-types/swift.svg", Tint::Brand(0xF05138)),
        "html" | "htm" => mark("icons/file-types/html5.svg", Tint::Brand(0xE34F26)),
        "css" => mark("icons/file-types/css.svg", Tint::Brand(0x663399)),
        "md" | "markdown" | "mdx" => mark("icons/file-types/markdown.svg", Tint::Text),
        "json" | "jsonc" | "json5" => mark("icons/file-types/json.svg", Tint::Text),
        "toml" => mark("icons/file-types/toml.svg", Tint::Brand(0x9C4121)),
        "yaml" | "yml" => mark("icons/file-types/yaml.svg", Tint::Brand(0xCB171E)),
        "sh" | "bash" | "zsh" => mark("icons/file-types/gnubash.svg", Tint::Brand(0x4EAA25)),
        "sql" | "sqlite" | "db" => mark("icons/database.svg", Tint::Muted),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "ico" | "avif" | "bmp" => {
            mark("icons/image.svg", Tint::Muted)
        }
        _ => GENERIC,
    }
}

/// The icon for `path`, sized and tinted. `text` and `muted` are the theme's
/// body and muted text colours.
pub fn render(path: &str, size: f32, text: Rgba, muted: Rgba) -> Svg {
    let icon = for_path(path);
    let color = match icon.tint {
        Tint::Brand(hex) => rgb(hex),
        Tint::Text => text,
        Tint::Muted => muted,
    };
    svg()
        .path(icon.asset_path)
        .size(px(size))
        .text_color(color)
        .flex_none()
}

macro_rules! file_type_assets {
    ($path:expr; $($name:literal),+ $(,)?) => {
        match $path {
            $( concat!("icons/file-types/", $name, ".svg") => Some(&include_bytes!(concat!("../../../apps/desktop/assets/icons/file-types/", $name, ".svg"))[..]), )+
            _ => None,
        }
    };
}

pub fn asset(path: &str) -> Option<&'static [u8]> {
    file_type_assets!(path;
        "typescript", "javascript", "rust", "python", "go", "swift", "html5", "css",
        "markdown", "json", "toml", "yaml", "gnubash",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logo_formats_use_their_mark_and_colour() {
        assert_eq!(
            for_path("apps/web/src/index.ts"),
            mark("icons/file-types/typescript.svg", Tint::Brand(0x3178C6))
        );
        assert_eq!(
            for_path("docs/index.HTML"),
            mark("icons/file-types/html5.svg", Tint::Brand(0xE34F26))
        );
        assert_eq!(
            for_path("crates/app/Cargo.toml"),
            mark("icons/file-types/toml.svg", Tint::Brand(0x9C4121))
        );
    }

    #[test]
    fn black_marks_follow_the_text_colour() {
        assert_eq!(for_path("src/main.rs").tint, Tint::Text);
        assert_eq!(for_path("README.md").tint, Tint::Text);
        assert_eq!(for_path("tsconfig.json").tint, Tint::Text);
    }

    #[test]
    fn formats_without_a_logo_use_muted_outline_icons() {
        assert_eq!(
            for_path("migrations/0012_items.sql"),
            mark("icons/database.svg", Tint::Muted)
        );
        assert_eq!(
            for_path("docs/chart.png"),
            mark("icons/image.svg", Tint::Muted)
        );
        assert_eq!(for_path("docs/strategy.pdf"), GENERIC);
        assert_eq!(for_path("Makefile"), GENERIC);
        assert_eq!(for_path(".gitignore"), GENERIC);
    }

    #[test]
    fn lock_files_win_over_their_extension() {
        for path in [
            "Cargo.lock",
            "bun.lock",
            "web/package-lock.json",
            "pnpm-lock.yaml",
        ] {
            assert_eq!(
                for_path(path),
                mark("icons/lock.svg", Tint::Muted),
                "{path}"
            );
        }
    }

    #[test]
    fn every_mark_is_bundled() {
        let paths = [
            "a.ts", "a.js", "a.rs", "a.py", "a.go", "a.swift", "a.html", "a.css", "a.md", "a.json",
            "a.toml", "a.yaml", "a.sh",
        ];
        for path in paths {
            let icon = for_path(path);
            assert!(
                asset(icon.asset_path).is_some(),
                "{path} -> {}",
                icon.asset_path
            );
        }
    }
}
