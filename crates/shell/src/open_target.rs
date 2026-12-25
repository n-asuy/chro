//! Human-click destinations. Filesystem I/O belongs to the caller, not this policy.
use editor_view::DocumentKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelKind {
    Markdown,
    Code,
    Table { xlsx: bool },
    Html,
    Image,
    Pdf,
    Media,
    Text,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenTarget {
    Browser(String),
    Panel {
        path: String,
        kind: PanelKind,
        line: Option<usize>,
        column: Option<usize>,
    },
    DefaultApp(String),
    Folder(String),
    Session(String),
}

#[derive(Clone, Copy, Default)]
pub struct Probe<'a> {
    pub directory: bool,
    pub head: Option<&'a [u8]>,
}

pub fn position(input: &str) -> (&str, Option<usize>, Option<usize>) {
    let Some((prefix, number)) = input.rsplit_once(':') else {
        return (input, None, None);
    };
    let Some(last) = number.parse::<usize>().ok().filter(|n| *n > 0) else {
        return (input, None, None);
    };
    if let Some((path, line)) = prefix.rsplit_once(':') {
        if let Some(line) = line.parse::<usize>().ok().filter(|n| *n > 0) {
            return (path, Some(line), Some(last));
        }
    }
    (prefix, Some(last), None)
}

pub fn text_head(bytes: &[u8]) -> bool {
    let bytes = &bytes[..bytes.len().min(8192)];
    if bytes.contains(&0) {
        return false;
    }
    if std::str::from_utf8(bytes).is_ok() {
        return true;
    }
    // An 8 KiB probe may end in the middle of a UTF-8 character.
    if std::str::from_utf8(bytes).is_err_and(|e| e.error_len().is_none()) {
        return true;
    }
    bytes
        .iter()
        .filter(|b| b.is_ascii_graphic() || b.is_ascii_whitespace())
        .count()
        * 100
        >= bytes.len() * 95
}

/// Formats chro has no viewer for. Listed so they are handed to their own
/// app without first being read as text; anything else unknown is tried as
/// text. XLSX is absent: the shared file viewer reads workbooks as tables.
const EXTERNAL_DOCUMENTS: &[&str] = &[
    "doc", "docx", "xls", "ppt", "pptx", "key", "numbers", "pages", "odt", "ods", "odp", "rtf",
];
const EXTERNAL_EXTENSIONS: &[&str] = &[
    "zip", "gz", "tgz", "bz2", "xz", "7z", "rar", "tar", "dmg", "pkg", "app", "exe", "msi", "psd",
    "ai", "sketch", "fig",
];

/// Only these document formats can open without a separate external-open step.
pub fn is_external_document(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            EXTERNAL_DOCUMENTS
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(ext))
        })
}

pub(crate) fn external_conversation_document(
    probe: &backend_protocol::PathProbe,
) -> Option<ui_core::host::ExternalTarget> {
    if !probe.exists || probe.kind.as_deref() != Some("file") {
        return None;
    }
    let path = probe.absolute_path.as_deref()?;
    if !is_external_document(std::path::Path::new(path)) {
        return None;
    }
    Some(ui_core::host::ExternalTarget::WorkspaceDocument {
        server_path: path.to_owned(),
        root: probe.root.clone()?,
    })
}

/// One way of looking at a file in the side panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileViewMode {
    Preview,
    Table,
    Diff,
    Source,
}

/// The views a file offers, the default first. A changed file offers its
/// diff (first for code, where the change is the point); a reference to a
/// line opens the file itself, where that line is.
pub fn file_view_modes(kind: PanelKind, changed: bool, at_line: bool) -> Vec<FileViewMode> {
    use FileViewMode::{Diff, Preview, Source, Table};
    let diff = changed.then_some(Diff);
    match kind {
        PanelKind::Markdown if at_line => [Some(Source), Some(Preview), diff]
            .into_iter()
            .flatten()
            .collect(),
        PanelKind::Markdown | PanelKind::Html => [Some(Preview), diff, Some(Source)]
            .into_iter()
            .flatten()
            .collect(),
        // A workbook has no text to diff or show as source.
        PanelKind::Table { xlsx: true } => vec![Table],
        PanelKind::Table { xlsx: false } => [Some(Table), diff, Some(Source)]
            .into_iter()
            .flatten()
            .collect(),
        PanelKind::Code | PanelKind::Text if at_line => {
            [Some(Source), diff].into_iter().flatten().collect()
        }
        PanelKind::Code | PanelKind::Text => [diff, Some(Source)].into_iter().flatten().collect(),
        PanelKind::Image | PanelKind::Pdf | PanelKind::Media => vec![Preview],
    }
}

/// The chosen view when the file still offers it, otherwise its default.
pub fn current_mode(modes: &[FileViewMode], chosen: Option<FileViewMode>) -> FileViewMode {
    chosen
        .filter(|mode| modes.contains(mode))
        .or_else(|| modes.first().copied())
        .unwrap_or(FileViewMode::Source)
}

/// Name-only viewer choice for change entries whose diff already supplies text.
/// Code/Text choices still require content sniffing for ordinary file clicks.
pub fn panel_kind_for_name(path: &str) -> Option<PanelKind> {
    let extension = std::path::Path::new(path)
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    // Known binary containers skip the head read; printable headers do not
    // make them text. XLSX has a shared table viewer, legacy XLS does not.
    if EXTERNAL_DOCUMENTS.contains(&extension.as_str())
        || EXTERNAL_EXTENSIONS.contains(&extension.as_str())
    {
        return None;
    }
    Some(match editor_view::detect_document_kind(path, false) {
        DocumentKind::Prose => PanelKind::Markdown,
        DocumentKind::Csv { .. } => PanelKind::Table { xlsx: false },
        DocumentKind::Html => PanelKind::Html,
        DocumentKind::Image => PanelKind::Image,
        DocumentKind::Pdf => PanelKind::Pdf,
        DocumentKind::Video | DocumentKind::Audio => PanelKind::Media,
        _ if editor_view::is_xlsx_path(path) => PanelKind::Table { xlsx: true },
        _ if std::path::Path::new(path).extension().is_none()
            || std::path::Path::new(path)
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with('.')) =>
        {
            PanelKind::Text
        }
        _ => PanelKind::Code,
    })
}

pub fn needs_text_probe(path: &str) -> bool {
    matches!(
        panel_kind_for_name(path),
        Some(PanelKind::Code | PanelKind::Text)
    )
}

pub fn classify(input: &str, probe: Probe<'_>) -> OpenTarget {
    let input = input.trim();
    if input.to_ascii_lowercase().starts_with("http://")
        || input.to_ascii_lowercase().starts_with("https://")
    {
        return OpenTarget::Browser(input.into());
    }
    if let Some(session) = input.strip_prefix('@') {
        return OpenTarget::Session(session.into());
    }
    let (path, line, column) = position(input);
    if probe.directory {
        return OpenTarget::Folder(path.into());
    }
    let Some(kind) = panel_kind_for_name(path) else {
        return OpenTarget::DefaultApp(path.into());
    };
    if matches!(kind, PanelKind::Code | PanelKind::Text) && !probe.head.is_some_and(text_head) {
        return OpenTarget::DefaultApp(path.into());
    }
    OpenTarget::Panel {
        path: path.into(),
        kind,
        line,
        column,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_click_destinations() {
        for url in ["https://example.com/a.md", "http://localhost:5173/pricing"] {
            assert_eq!(
                classify(url, Probe::default()),
                OpenTarget::Browser(url.into())
            );
        }
        for (path, kind) in [
            ("a.md", PanelKind::Markdown),
            ("a.markdown", PanelKind::Markdown),
            ("a.mdx", PanelKind::Markdown),
            ("a.rs", PanelKind::Code),
            ("a.txt", PanelKind::Code),
            ("Makefile", PanelKind::Text),
            (".env.example", PanelKind::Text),
            ("a.csv", PanelKind::Table { xlsx: false }),
            ("a.tsv", PanelKind::Table { xlsx: false }),
            ("a.xlsx", PanelKind::Table { xlsx: true }),
            ("a.html", PanelKind::Html),
            ("map.svg", PanelKind::Html),
            ("a.png", PanelKind::Image),
            ("a.pdf", PanelKind::Pdf),
            ("a.mp4", PanelKind::Media),
            ("a.mp3", PanelKind::Media),
        ] {
            assert_eq!(
                classify(
                    path,
                    Probe {
                        head: Some(b"text\n"),
                        ..Default::default()
                    }
                ),
                OpenTarget::Panel {
                    path: path.into(),
                    kind,
                    line: None,
                    column: None
                },
                "{path}"
            );
        }
        for path in ["blob", "a.docx", "a.zip", "a.key", "a.xls"] {
            assert_eq!(
                classify(
                    path,
                    Probe {
                        head: Some(b"\0binary"),
                        ..Default::default()
                    }
                ),
                OpenTarget::DefaultApp(path.into())
            );
        }
        assert_eq!(
            classify(
                "out/",
                Probe {
                    directory: true,
                    ..Default::default()
                }
            ),
            OpenTarget::Folder("out/".into())
        );
        assert_eq!(
            classify("@ch/session", Probe::default()),
            OpenTarget::Session("ch/session".into())
        );
    }
    #[test]
    fn name_policy_needs_no_stand_in_probe_for_diff_entries() {
        for (path, expected) in [
            ("deleted.MARKDOWN", Some(PanelKind::Markdown)),
            ("missing.rs", Some(PanelKind::Code)),
            ("Makefile", Some(PanelKind::Text)),
            (".env.example", Some(PanelKind::Text)),
            ("a.csv", Some(PanelKind::Table { xlsx: false })),
            ("a.XLSX", Some(PanelKind::Table { xlsx: true })),
            ("a.xls", None),
            ("a.zip", None),
            ("a.png", Some(PanelKind::Image)),
        ] {
            assert_eq!(panel_kind_for_name(path), expected, "{path}");
        }
        // A name-only code/text decision is sufficient for a diff row, but
        // ordinary file clicks still need a real text probe.
        assert_eq!(
            classify("missing.rs", Probe::default()),
            OpenTarget::DefaultApp("missing.rs".into())
        );
        assert!(needs_text_probe("Makefile"));
        assert!(needs_text_probe("src/a.rs"));
        assert!(!needs_text_probe("a.xls"));
        assert!(!needs_text_probe("a.xlsx"));
        assert!(!needs_text_probe("a.md"));
        assert_eq!(
            classify(
                "a.xls",
                Probe {
                    head: Some(b"printable container"),
                    directory: false
                }
            ),
            OpenTarget::DefaultApp("a.xls".into())
        );
    }
    #[test]
    fn file_kinds_follow_the_name() {
        for (path, kind) in [
            ("docs/notes.md", PanelKind::Markdown),
            ("README.markdown", PanelKind::Markdown),
            ("page.MDX", PanelKind::Markdown),
            ("out/report.html", PanelKind::Html),
            ("index.htm", PanelKind::Html),
            ("data/rates.csv", PanelKind::Table { xlsx: false }),
            ("data/rates.tsv", PanelKind::Table { xlsx: false }),
            ("out/chart.png", PanelKind::Image),
            ("clip.mp4", PanelKind::Media),
            ("voice.m4a", PanelKind::Media),
            ("spec.pdf", PanelKind::Pdf),
            ("src/pricing.tsx", PanelKind::Code),
            ("Cargo.toml", PanelKind::Code),
            // Without an extension the read decides.
            ("Makefile", PanelKind::Text),
            ("/repo/.env.example", PanelKind::Text),
            ("/repo/.gitignore", PanelKind::Text),
        ] {
            assert_eq!(panel_kind_for_name(path), Some(kind), "{path}");
        }
    }

    #[test]
    fn conversation_documents_require_a_verified_workspace_file() {
        let mut probe = backend_protocol::PathProbe {
            exists: true,
            kind: Some("file".into()),
            absolute_path: Some("/repo/提案.PPTX".into()),
            root: Some("/repo".into()),
            relative_path: Some("提案.PPTX".into()),
            line: None,
            column: None,
        };
        assert_eq!(
            external_conversation_document(&probe),
            Some(ui_core::host::ExternalTarget::WorkspaceDocument {
                server_path: "/repo/提案.PPTX".into(),
                root: "/repo".into(),
            })
        );
        for path in [
            "/repo/page.html",
            "/repo/data.xlsx",
            "/repo/setup.msi",
            "/repo/report.PPTX.EXE",
            "/repo/tool.APP",
            "/repo/install.PKG",
            "/repo/run.sh",
            "/repo/run.command",
            "/repo/run.ps1",
            "/repo/run.bat",
            "/repo/run.js",
            "/repo/run.py",
            "/repo/a.zip",
        ] {
            probe.absolute_path = Some(path.into());
            assert_eq!(external_conversation_document(&probe), None);
        }
        probe.absolute_path = Some("/repo/提案.pptx".into());
        probe.kind = Some("directory".into());
        assert_eq!(external_conversation_document(&probe), None);
        probe.kind = Some("file".into());
        probe.root = None;
        assert_eq!(external_conversation_document(&probe), None);
    }

    #[test]
    fn formats_chro_cannot_show_go_to_the_operating_system() {
        for path in [
            "docs/contract.docx",
            "data/rates.xls",
            "deck.pptx",
            "talk.key",
            "budget.numbers",
            "notes.odt",
            "letter.rtf",
            "out.zip",
            "build.tar.gz",
            "build.tgz",
            "logs.tar.bz2",
            "Chro.dmg",
            "setup.msi",
            "cover.psd",
            "board.fig",
        ] {
            assert_eq!(panel_kind_for_name(path), None, "{path}");
        }
    }

    #[test]
    fn markdown_offers_its_preview_first_and_its_diff_when_changed() {
        use FileViewMode::*;
        assert_eq!(
            file_view_modes(PanelKind::Markdown, false, false),
            [Preview, Source]
        );
        assert_eq!(
            file_view_modes(PanelKind::Markdown, true, false),
            [Preview, Diff, Source]
        );
    }

    #[test]
    fn a_changed_code_file_offers_its_diff_first() {
        use FileViewMode::*;
        assert_eq!(
            file_view_modes(PanelKind::Code, true, false),
            [Diff, Source]
        );
        assert_eq!(file_view_modes(PanelKind::Code, false, false), [Source]);
        assert_eq!(
            file_view_modes(PanelKind::Text, true, false),
            [Diff, Source]
        );
    }

    #[test]
    fn a_line_reference_opens_the_file_itself() {
        use FileViewMode::*;
        assert_eq!(file_view_modes(PanelKind::Code, true, true), [Source, Diff]);
        assert_eq!(
            file_view_modes(PanelKind::Markdown, true, true),
            [Source, Preview, Diff]
        );
    }

    #[test]
    fn tables_show_as_a_grid_and_html_as_a_page() {
        use FileViewMode::*;
        assert_eq!(
            file_view_modes(PanelKind::Table { xlsx: false }, true, false),
            [Table, Diff, Source]
        );
        assert_eq!(
            file_view_modes(PanelKind::Html, false, false),
            [Preview, Source]
        );
        assert_eq!(
            file_view_modes(PanelKind::Html, true, false),
            [Preview, Diff, Source]
        );
        assert_eq!(
            file_view_modes(PanelKind::Table { xlsx: true }, true, false),
            [Table]
        );
    }

    #[test]
    fn media_shows_as_it_is() {
        for kind in [PanelKind::Image, PanelKind::Media, PanelKind::Pdf] {
            assert_eq!(file_view_modes(kind, true, false), [FileViewMode::Preview]);
        }
    }

    #[test]
    fn the_chosen_view_holds_only_while_the_file_offers_it() {
        use FileViewMode::*;
        assert_eq!(current_mode(&[Diff, Source], Some(Source)), Source);
        assert_eq!(current_mode(&[Diff, Source], None), Diff);
        // The diff is gone once the change is: back to the default.
        assert_eq!(current_mode(&[Source], Some(Diff)), Source);
    }

    #[test]
    fn positions_and_sniffing() {
        assert_eq!(position("src/foo.ts:24"), ("src/foo.ts", Some(24), None));
        assert_eq!(
            position("src/foo.ts:24:3"),
            ("src/foo.ts", Some(24), Some(3))
        );
        assert!(text_head("日本語\n".as_bytes()));
        assert!(!text_head(b"a\0b"));
        assert!(!text_head(&[255; 32]));
    }
}
