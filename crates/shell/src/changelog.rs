//! Build-bundled changelog and the exact release-note parser used by the
//! pinned desktop baseline.

use std::ops::Range;
use std::sync::OnceLock;

pub const SOURCE: &str = include_str!("../../../apps/desktop/assets/CHANGELOG.md");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangelogRelease {
    pub version: String,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineSegment {
    pub code: bool,
    pub range: Range<usize>,
}

pub fn releases() -> &'static [ChangelogRelease] {
    static RELEASES: OnceLock<Vec<ChangelogRelease>> = OnceLock::new();
    RELEASES.get_or_init(|| parse(SOURCE))
}

pub fn parse(source: &str) -> Vec<ChangelogRelease> {
    let mut releases: Vec<ChangelogRelease> = Vec::new();
    for raw_line in source.lines() {
        if let Some(version) = raw_line.strip_prefix("## ").map(str::trim) {
            if !version.is_empty() {
                releases.push(ChangelogRelease {
                    version: version.to_string(),
                    notes: Vec::new(),
                });
            }
            continue;
        }
        let Some(current) = releases.last_mut() else {
            continue;
        };
        let trimmed_start = raw_line.trim_start();
        if let Some(note) = trimmed_start
            .strip_prefix("- ")
            .or_else(|| trimmed_start.strip_prefix("* "))
        {
            current.notes.push(note.trim().to_string());
            continue;
        }
        let line = raw_line.trim();
        if !line.is_empty() {
            if let Some(previous) = current.notes.last_mut() {
                previous.push(' ');
                previous.push_str(line);
            }
        }
    }
    releases
}

pub fn split_inline_code(text: &str) -> Vec<InlineSegment> {
    let mut segments = Vec::new();
    let mut index = 0;
    while index < text.len() {
        let Some(open_offset) = text[index..].find('`') else {
            segments.push(InlineSegment {
                code: false,
                range: index..text.len(),
            });
            break;
        };
        let open = index + open_offset;
        let Some(close_offset) = text[open + 1..].find('`') else {
            segments.push(InlineSegment {
                code: false,
                range: index..text.len(),
            });
            break;
        };
        let close = open + 1 + close_offset;
        if open > index {
            segments.push(InlineSegment {
                code: false,
                range: index..open,
            });
        }
        segments.push(InlineSegment {
            code: true,
            range: open + 1..close,
        });
        index = close + 1;
    }
    segments.retain(|segment| !segment.range.is_empty());
    segments
}

pub fn is_current_version(version: &str) -> bool {
    normalize_version(version) == normalize_version(crate::product::version())
}

fn normalize_version(version: &str) -> &str {
    version
        .trim()
        .strip_prefix(['v', 'V'])
        .unwrap_or(version.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_parser_matches_heading_bullet_and_wrapped_line_contract() {
        assert_eq!(
            parse("# Changelog\nintro\n\n## 2.0.0\n- First `thing`\n  continues\n* Second\n\n## v1.0.0\n- Old\n"),
            vec![
                ChangelogRelease {
                    version: "2.0.0".into(),
                    notes: vec!["First `thing` continues".into(), "Second".into()],
                },
                ChangelogRelease {
                    version: "v1.0.0".into(),
                    notes: vec!["Old".into()],
                },
            ]
        );
    }

    #[test]
    fn inline_code_ranges_preserve_unterminated_ticks_as_text() {
        let text = "Use `chro task` now";
        let segments = split_inline_code(text);
        assert_eq!(
            segments
                .iter()
                .map(|segment| (segment.code, &text[segment.range.clone()]))
                .collect::<Vec<_>>(),
            vec![(false, "Use "), (true, "chro task"), (false, " now")]
        );
        assert_eq!(
            split_inline_code("broken `tick"),
            vec![InlineSegment {
                code: false,
                range: 0..12
            }]
        );
    }
}
