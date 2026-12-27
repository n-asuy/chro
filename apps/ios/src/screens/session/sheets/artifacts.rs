//! Outputs in the current session's loaded history. Use the actual list keys
//! so a tool inside a collapsed timeline has a reachable source too.
use super::{counted_header, sheet_row, SessionScreen};
use crate::screens::session::Row;
use crate::services::conversation::links::{looks_like_file_path, ImageSource, LinkDestination};
use crate::services::conversation::EntryKind;
use crate::services::files::file_name;
use crate::theme::{TextStyled, ThemeExt};
use crate::ui::{icon, text};
use gpui::{div, prelude::*, px, App, Context, Entity, IntoElement, SharedString, Window};
use log_types::{ActionType, FileChange, ToolStatus};
use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Artifact {
    title: String,
    path: Option<String>,
    source: String,
    image: bool,
}

#[derive(Hash, PartialEq, Eq)]
enum Key {
    File(String),
    Image(String),
    Inline(&'static str, String),
}

#[derive(Default)]
struct Index {
    items: HashMap<Key, (usize, Artifact)>,
    sequence: usize,
}

fn clean(path: &str) -> &str {
    path.trim().trim_start_matches("./")
}

impl Index {
    fn add(&mut self, key: Key, title: String, source: &str, image: bool) {
        let path = match &key {
            Key::File(path) => Some(path.clone()),
            _ => None,
        };
        self.sequence += 1;
        self.items.insert(
            key,
            (
                self.sequence,
                Artifact {
                    title,
                    path,
                    source: source.to_owned(),
                    image,
                },
            ),
        );
    }

    fn file(&mut self, path: &str, source: &str, image: bool) {
        let path = clean(path);
        if path.is_empty()
            || path.ends_with('/')
            || path.split('/').any(|part| part == ".chro-context")
        {
            return;
        }
        let image = image || crate::services::diff::is_image(path);
        self.add(
            Key::File(path.to_owned()),
            file_name(path).to_owned(),
            source,
            image,
        );
    }

    fn edit(&mut self, path: &str, changes: &[FileChange], source: &str) {
        let mut current = path;
        for change in changes {
            match change {
                FileChange::Rename { new_path } => {
                    self.items.remove(&Key::File(clean(current).to_owned()));
                    current = new_path;
                }
                FileChange::Delete => {
                    self.items.remove(&Key::File(clean(current).to_owned()));
                }
                _ => {}
            }
        }
        if !matches!(changes.last(), Some(FileChange::Delete)) {
            self.file(current, source, false);
        }
    }

    fn markup(&mut self, lang: &str, body: &str, source: &str) {
        let body = body.trim();
        if body.is_empty() {
            return;
        }
        let kind = match lang.to_ascii_lowercase().as_str() {
            "html" | "htm" => "HTML",
            "svg" => "SVG",
            "" | "xml" => {
                let prefix = body
                    .chars()
                    .take(16)
                    .collect::<String>()
                    .to_ascii_lowercase();
                if prefix.starts_with("<svg") {
                    "SVG"
                } else if prefix.starts_with("<html") || prefix.starts_with("<!doctype html") {
                    "HTML"
                } else {
                    return;
                }
            }
            _ => return,
        };
        let snippet: String = body
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(60)
            .collect();
        self.add(
            Key::Inline(kind, body.to_owned()),
            format!("{kind} · {snippet}"),
            source,
            kind == "SVG",
        );
    }

    fn reply(&mut self, text: &str, source: &str) {
        let mut language = None;
        let mut code = String::new();
        let mut raw = None;
        for (event, range) in Parser::new(text).into_offset_iter() {
            match event {
                Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                    language = Some(
                        info.split_whitespace()
                            .next()
                            .unwrap_or_default()
                            .to_owned(),
                    );
                }
                Event::Text(s) if language.is_some() => code.push_str(&s),
                Event::End(TagEnd::CodeBlock) => {
                    if let Some(lang) = language.take() {
                        self.markup(&lang, &code, source);
                        code.clear();
                    }
                }
                Event::Start(Tag::HtmlBlock) => raw = Some(range.start),
                Event::End(TagEnd::HtmlBlock) => {
                    if let Some(start) = raw.take() {
                        let body = &text[start..range.end];
                        let lang = if body
                            .trim_start()
                            .get(..4)
                            .is_some_and(|tag| tag.eq_ignore_ascii_case("<svg"))
                        {
                            "svg"
                        } else {
                            "html"
                        };
                        self.markup(lang, body, source);
                    }
                }
                Event::InlineHtml(tag) => {
                    let lower = tag.to_ascii_lowercase();
                    if lower.starts_with("<svg") || lower.starts_with("<html") {
                        raw = Some(range.start);
                    }
                    if lower == "</svg>"
                        || lower == "</html>"
                        || lower.ends_with("/>") && lower.starts_with("<svg")
                    {
                        if let Some(start) = raw.take() {
                            self.markup("", &text[start..range.end], source);
                        }
                    }
                }
                Event::Start(Tag::Image { dest_url, .. }) => {
                    // Do not decode potentially large data URLs just to list them.
                    let url = dest_url.trim();
                    if url
                        .get(..11)
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:image/"))
                    {
                        self.add(
                            Key::Image(url.to_owned()),
                            "Inline image".to_owned(),
                            source,
                            true,
                        );
                        continue;
                    }
                    match ImageSource::of(url) {
                        ImageSource::Remote(url) => {
                            let label = ImageSource::chip_label(
                                "",
                                url.split(['?', '#']).next().unwrap_or_default(),
                            );
                            self.add(Key::Image(url), label, source, true);
                        }
                        ImageSource::Absolute(path) | ImageSource::Relative(path) => {
                            self.file(&path, source, true)
                        }
                        _ => {}
                    }
                }
                Event::Start(Tag::Link { dest_url, .. }) | Event::Code(dest_url) => {
                    if let LinkDestination::Path(path) = LinkDestination::of(&dest_url) {
                        if looks_like_file_path(&path) && file_name(&path).contains('.') {
                            self.file(&path, source, false);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

// Rebuild from the current snapshot while the sheet is open. Streamed edits
// replace their previous contents and repeated outputs point to the latest row.
fn artifacts(rows: &[Row]) -> Vec<Artifact> {
    let mut index = Index::default();
    let start = rows
        .iter()
        .rposition(|row| matches!(row, Row::ForkPoint { .. }))
        .map_or(0, |i| i + 1);
    for row in &rows[start..] {
        match row {
            Row::Entry { entry, .. } => {
                if let EntryKind::Assistant(text) = &entry.kind {
                    index.reply(text, row.key());
                }
            }
            Row::Steps { steps, .. } => {
                for entry in &steps.entries {
                    if let EntryKind::Tool(tool) = &entry.kind {
                        if let (ToolStatus::Success, ActionType::FileEdit { path, changes }) =
                            (&tool.status, &tool.action)
                        {
                            index.edit(path, changes, row.key());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let mut items: Vec<_> = index.items.into_values().collect();
    items.sort_unstable_by_key(|(seq, _)| std::cmp::Reverse(*seq));
    items.into_iter().map(|(_, item)| item).collect()
}

struct ArtifactsSheet {
    screen: Entity<SessionScreen>,
    items: Vec<Artifact>,
    asked: Vec<String>,
}

impl SessionScreen {
    pub(in crate::screens::session) fn show_artifacts(&self, cx: &mut Context<Self>) {
        let screen = cx.entity();
        let view = cx.new(|cx| {
            cx.observe(&screen, |sheet: &mut ArtifactsSheet, screen, cx| {
                sheet.items = artifacts(&screen.read(cx).rows);
                cx.notify();
            })
            .detach();
            ArtifactsSheet {
                screen,
                items: artifacts(&self.rows),
                asked: Vec::new(),
            }
        });
        self.shell
            .sheets
            .update(cx, |sheets, cx| sheets.present(view.into(), false, cx));
    }
}

impl Render for ArtifactsSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let screen = self.screen.read(cx);
        let sheets = screen.shell.sheets.clone();
        let items = &self.items;
        let earlier = matches!(screen.rows.first(), Some(Row::HistoryLoader));
        let loading = screen.is_loading_earlier;
        let paths: Vec<_> = items.iter().filter_map(|item| item.path.clone()).collect();
        if screen.media.is_some() && paths != self.asked {
            self.asked = paths.clone();
            let screen = self.screen.clone();
            cx.defer(move |cx| screen.update(cx, |screen, cx| screen.request_paths(paths, cx)));
        }
        let mut list = div()
            .id("artifacts")
            .max_h(px(460.))
            .overflow_y_scroll()
            .px(px(8.))
            .pb(px(8.))
            .flex()
            .flex_col();
        if items.is_empty() {
            list = list.child(
                div()
                    .p(px(12.))
                    .text_style(text::HINT)
                    .text_color(p.t300)
                    .child("No artifacts in loaded messages"),
            );
        }
        let count = items.len();
        for (n, item) in items.iter().cloned().enumerate() {
            list = list.child(self.row(n, item, cx));
        }
        if earlier {
            let screen = self.screen.clone();
            list = list.child(
                sheet_row("artifacts-earlier".into(), !loading, cx)
                    .flex_none()
                    .text_color(p.primary)
                    .child(if loading {
                        "Loading earlier messages…"
                    } else {
                        "Load earlier messages"
                    })
                    .when(!loading, |b| {
                        b.on_click(move |_, _, cx| screen.update(cx, |s, cx| s.load_earlier(cx)))
                    }),
            );
        }
        div()
            .flex()
            .flex_col()
            .child(counted_header("Artifacts", count, &sheets, cx))
            .child(list)
    }
}

impl ArtifactsSheet {
    fn row(&self, n: usize, item: Artifact, cx: &App) -> impl IntoElement {
        let p = cx.palette().clone();
        let screen = self.screen.clone();
        let sheets = screen.read(cx).shell.sheets.clone();
        let target = screen.read(cx).media.as_ref().and_then(|m| {
            let target = m.path_target_of(item.path.as_deref()?)?;
            (!target.is_directory).then(|| (m.clone(), target))
        });
        let source = item.source;
        let jump = sheet_row(SharedString::from(format!("artifact-{n}")), true, cx)
            .flex_1()
            .min_w_0()
            .child(icon(
                if item.image { "image" } else { "file-text" },
                18.,
                p.t300,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(p.fg)
                            .child(item.title),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_style(text::HINT)
                            .text_color(p.t300)
                            .child(item.path.map_or_else(
                                || "Go to message".to_owned(),
                                |path| format!("Go to message · {path}"),
                            )),
                    ),
            )
            .on_click({
                let sheets = sheets.clone();
                move |_, _, cx| {
                    sheets.update(cx, |s, cx| s.dismiss(cx));
                    screen.update(cx, |s, cx| {
                        if let Some(i) = s.rows.iter().position(|r| r.key() == source) {
                            if matches!(s.rows[i], Row::Steps { .. }) {
                                s.toggle(
                                    i,
                                    |mem| {
                                        mem.steps_open.insert(source.clone(), true);
                                    },
                                    cx,
                                );
                            }
                            s.jump_to(&source, cx);
                        }
                    });
                }
            });
        div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .child(jump)
            .when_some(target, |row, (media, target)| {
                row.child(
                    div()
                        .id(SharedString::from(format!("artifact-open-{n}")))
                        .px(px(12.))
                        .min_h(px(44.))
                        .flex()
                        .items_center()
                        .text_style(text::MENU_ITEM)
                        .text_color(p.primary)
                        .active(|s| s.bg(p.muted))
                        .child("Open")
                        .on_click(move |_, window, cx| {
                            sheets.update(cx, |s, cx| s.dismiss(cx));
                            media.open(target.clone(), window, cx);
                        }),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::session::layout::Steps;
    use crate::services::conversation::{Entry, ToolUse};

    fn entry(id: &str, kind: EntryKind) -> Entry {
        Entry {
            id: id.into(),
            run_id: "run".into(),
            timestamp: None,
            kind,
        }
    }

    fn reply(id: &str, text: &str) -> Row {
        Row::Entry {
            entry: entry(id, EntryKind::Assistant(text.into())),
            actions: None,
        }
    }

    fn edit(id: &str, path: &str, status: ToolStatus, changes: Vec<FileChange>) -> Row {
        let tool = ToolUse {
            name: "Edit".into(),
            action: ActionType::FileEdit {
                path: path.into(),
                changes,
            },
            status,
            content: String::new(),
        };
        Row::Steps {
            steps: Steps {
                id: format!("steps:{id}"),
                entries: vec![entry(id, EntryKind::Tool(Box::new(tool)))],
                latest_plan: None,
                running: false,
                is_live: false,
                awaiting_approval: false,
                label: None,
            },
            dialog: None,
        }
    }

    #[test]
    fn repeated_files_use_the_latest_message_and_keep_distinct_directories() {
        let items = artifacts(&[
            edit("a", "out/my plot.png", ToolStatus::Success, vec![]),
            reply("b", "[plot](./out/my%20plot.png) and `other/my plot.png`"),
            reply("c", "![plot](out/my%20plot.png)"),
        ]);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].path.as_deref(), Some("out/my plot.png"));
        assert_eq!(items[0].source, "c");
        assert!(items[0].image);
        assert_eq!(items[1].path.as_deref(), Some("other/my plot.png"));
    }

    #[test]
    fn successful_changes_move_or_remove_files_and_target_the_timeline() {
        let mut rows = vec![
            edit("a", "old.txt", ToolStatus::Success, vec![]),
            edit(
                "b",
                "old.txt",
                ToolStatus::Success,
                vec![FileChange::Rename {
                    new_path: "new.txt".into(),
                }],
            ),
            edit("c", "new.txt", ToolStatus::Failed, vec![FileChange::Delete]),
            edit("d", "pending.txt", ToolStatus::Created, vec![]),
        ];
        let items = artifacts(&rows);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].source, "steps:b");
        assert_eq!(items[0].title, "new.txt");
        rows.push(edit(
            "e",
            "new.txt",
            ToolStatus::Success,
            vec![FileChange::Delete],
        ));
        assert!(artifacts(&rows).is_empty());
    }

    #[test]
    fn streamed_markup_is_replaced_and_identical_blocks_share_one_source() {
        let mut rows = vec![
            reply("one", "~~~HTML preview\n<div>Hello</div>\n~~~"),
            reply("two", "```svg\n<svg>"),
        ];
        assert_eq!(artifacts(&rows).len(), 2);
        rows[1] = reply(
            "two",
            "```html\n<div>Hello</div>\n```\n\nHere: <svg><path/></svg>",
        );
        let items = artifacts(&rows);
        assert_eq!(items.len(), 2);
        assert!(items[0].title.starts_with("SVG · <svg><path/></svg>"));
        assert!(items[1].title.starts_with("HTML"));
        assert!(items.iter().all(|i| i.source == "two" && i.path.is_none()));
    }

    #[test]
    fn only_current_session_outputs_and_no_code_samples_or_prompt_attachments() {
        let items = artifacts(&[
            reply("old", "[old](previous.pdf)"),
            Row::ForkPoint {
                point: crate::services::conversation::BranchPoint {
                    source_session_id: "parent".into(),
                    source_title: None,
                    fork: None,
                    turn_prompt: None,
                    turn_ended: None,
                    copied: true,
                },
                title: String::new(),
            },
            reply("a", "![input](.chro-context/input.png) [web](https://example.com/a.pdf)\n\n```rust\n[example](demo.pdf)\n```"),
            reply("b", "<html><body>page</body></html>"),
            reply("c", "![one](https://example.com/a.png?secret=1) ![two](data:image/png;base64,YQ==)"),
        ]);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].title, "Inline image");
        assert_eq!(items[1].title, "a.png");
        assert!(items[2].title.starts_with("HTML"));
    }
}
