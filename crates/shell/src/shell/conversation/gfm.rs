//! Chat Markdown uses the GFM grammar independently of the document editor.
use super::*;
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

pub(super) fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_WIKILINKS
}

fn empty_inline() -> ConversationInlineText {
    ConversationInlineText {
        text: String::new(),
        runs: Vec::new(),
        links: Vec::new(),
        slug_candidates: Vec::new(),
    }
}

fn is_bare_file_candidate(action: &ConversationLinkAction) -> bool {
    match action {
        ConversationLinkAction::File(path) => {
            let (path, _, _) = crate::open_target::position(path);
            !path.contains(['/', '\\']) && std::path::Path::new(path).extension().is_none()
        }
        _ => false,
    }
}

fn push_text(
    inline: &mut ConversationInlineText,
    text: &str,
    style: ConversationInlineStyle,
    action: Option<ConversationLinkAction>,
) {
    let start = inline.text.len();
    let links = action.map(|action| ConversationLink {
        hit_range: start..start + text.len(),
        action,
    });
    push_linked_text(inline, text, style, links);
}

fn push_linked_text(
    inline: &mut ConversationInlineText,
    text: &str,
    style: ConversationInlineStyle,
    links: impl IntoIterator<Item = ConversationLink>,
) {
    let start = inline.text.len();
    inline.text.push_str(text);
    let end = inline.text.len();
    if start == end {
        return;
    }
    let mut cursor = start;
    for link in links {
        if cursor < link.hit_range.start {
            inline.runs.push(ConversationInlineRun {
                range: cursor..link.hit_range.start,
                style,
            });
        }
        inline.runs.push(ConversationInlineRun {
            range: link.hit_range.clone(),
            style: if style == ConversationInlineStyle::Code {
                if is_bare_file_candidate(&link.action) {
                    ConversationInlineStyle::Code
                } else {
                    ConversationInlineStyle::CodeLink
                }
            } else {
                ConversationInlineStyle::Link
            },
        });
        cursor = link.hit_range.end;
        inline.links.push(link);
    }
    if cursor < end {
        inline.runs.push(ConversationInlineRun {
            range: cursor..end,
            style,
        });
    }
}

fn link_action(target: &str) -> Option<ConversationLinkAction> {
    if target.starts_with("#note:") || target.starts_with("#ref:") {
        Some(ConversationLinkAction::Anchor {
            target: target.to_string(),
            owner_row: None,
        })
    } else if let Some(url) = safe_external_url(target) {
        Some(ConversationLinkAction::External(url))
    } else if looks_like_conversation_file_path(target) {
        Some(ConversationLinkAction::File(
            normalize_conversation_file_path_href(target),
        ))
    } else {
        None
    }
}

pub(super) fn inline_pieces(source: &str) -> Vec<ConversationInlinePiece> {
    let mut inline = empty_inline();
    let mut pieces = Vec::new();
    let mut styles = Vec::new();
    let mut links = Vec::new();
    let mut image: Option<(String, String)> = None;
    let mut skip_definition = 0usize;
    let mut in_code_block = false;
    for event in pulldown_cmark::TextMergeStream::new(Parser::new_ext(source, options())) {
        match event {
            Event::Start(Tag::FootnoteDefinition(_)) => {
                skip_definition += 1;
                continue;
            }
            Event::End(TagEnd::FootnoteDefinition) => {
                skip_definition = skip_definition.saturating_sub(1);
                continue;
            }
            _ if skip_definition > 0 => continue,
            Event::Start(Tag::CodeBlock(_)) => in_code_block = true,
            Event::End(TagEnd::CodeBlock) => in_code_block = false,
            Event::Start(Tag::Strong) => styles.push(ConversationInlineStyle::Bold),
            Event::Start(Tag::Emphasis) => styles.push(ConversationInlineStyle::Emphasis),
            Event::Start(Tag::Strikethrough) => styles.push(ConversationInlineStyle::Strike),
            Event::End(TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough) => {
                styles.pop();
            }
            Event::Start(Tag::Link {
                dest_url,
                link_type,
                ..
            }) => {
                let action = if matches!(link_type, pulldown_cmark::LinkType::WikiLink { .. }) {
                    Some(ConversationLinkAction::File(dest_url.to_string()))
                } else {
                    link_action(&dest_url)
                };
                links.push(action);
            }
            Event::End(TagEnd::Link) => {
                links.pop();
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                if !inline.text.is_empty() {
                    pieces.push(ConversationInlinePiece::Text(std::mem::replace(
                        &mut inline,
                        empty_inline(),
                    )));
                }
                image = Some((String::new(), dest_url.to_string()));
            }
            Event::End(TagEnd::Image) => {
                if let Some((alt, url)) = image.take() {
                    pieces.push(ConversationInlinePiece::Image { alt, url });
                }
            }
            Event::Text(value) => {
                if let Some((alt, _)) = &mut image {
                    alt.push_str(&value);
                } else if in_code_block {
                    push_text(&mut inline, &value, ConversationInlineStyle::Code, None);
                } else {
                    let style = styles
                        .last()
                        .copied()
                        .unwrap_or(ConversationInlineStyle::Body);
                    let action = links.last().cloned().flatten();
                    if style == ConversationInlineStyle::Body && action.is_none() {
                        // An unsupported explicit destination still owns its label.
                        let detected = if links.is_empty() {
                            bare_prose_links(&value, inline.text.len())
                        } else {
                            bare_external_links(&value, inline.text.len())
                        };
                        push_linked_text(&mut inline, &value, style, detected);
                    } else {
                        push_text(&mut inline, &value, style, action);
                    }
                }
            }
            Event::Code(value) => {
                let action = code_web_url(&value)
                    .map(ConversationLinkAction::External)
                    .or_else(|| {
                        looks_like_conversation_file_path(&value).then(|| {
                            ConversationLinkAction::File(normalize_conversation_file_path_href(
                                &value,
                            ))
                        })
                    });
                push_text(&mut inline, &value, ConversationInlineStyle::Code, action);
            }
            Event::SoftBreak | Event::HardBreak => {
                push_text(&mut inline, "\n", ConversationInlineStyle::Body, None)
            }
            Event::FootnoteReference(label) => push_text(
                &mut inline,
                &format!("[{label}]"),
                ConversationInlineStyle::Link,
                None,
            ),
            Event::End(TagEnd::Paragraph) if !inline.text.is_empty() => {}
            _ => {}
        }
    }
    if !inline.text.is_empty() {
        inline.slug_candidates = inline
            .runs
            .iter()
            .flat_map(|run| {
                let kind = if matches!(
                    run.style,
                    ConversationInlineStyle::Code | ConversationInlineStyle::CodeLink
                ) {
                    parser::SpanKind::CodeText
                } else {
                    parser::SpanKind::Plain
                };
                span_slug_ranges(kind, &inline.text[run.range.clone()])
                    .into_iter()
                    .map(|range| run.range.start + range.start..run.range.start + range.end)
            })
            .filter(|range| {
                let in_code = inline.runs.iter().any(|run| {
                    matches!(
                        run.style,
                        ConversationInlineStyle::Code | ConversationInlineStyle::CodeLink
                    ) && ranges_overlap(&run.range, range)
                });
                !inline.links.iter().any(|link| {
                    ranges_overlap(&link.hit_range, range)
                        && !(in_code && is_bare_file_candidate(&link.action))
                })
            })
            .map(|range| SessionSlugCandidate {
                slug: inline.text[range.clone()].to_string(),
                range,
            })
            .collect();
        pieces.push(ConversationInlinePiece::Text(inline));
    }
    pieces
}

/// Code spans open only recognizable public web hosts or localhost.
pub(super) fn code_web_url(value: &str) -> Option<String> {
    let value = value.trim();
    if value.starts_with("http://") || value.starts_with("https://") {
        let url = url::Url::parse(value).ok()?;
        let host = url.host_str()?;
        if host == "localhost" || safe_external_url(host).is_some() {
            Some(value.to_string())
        } else {
            None
        }
    } else if value
        .split('/')
        .next()
        .is_some_and(|host| host.contains(':'))
    {
        None
    } else {
        safe_external_url(value)
            .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
    }
}

/// Resolve document-wide references before blocks are split into virtual rows.
pub(super) fn prepare_source(content: &str) -> String {
    use pulldown_cmark::LinkType;
    let mut parser = Parser::new_ext(content, options()).into_offset_iter();
    let events = parser.by_ref().collect::<Vec<_>>();
    // A following unindented reference definition belongs to the document,
    // rather than the preceding note's lazy paragraph continuation.
    let mut boundaries = Vec::new();
    for (event, range) in &events {
        if !matches!(event, Event::Start(Tag::FootnoteDefinition(_))) {
            continue;
        }
        let mut offset = range.start;
        for (index, line) in content[range.clone()].split_inclusive('\n').enumerate() {
            if index > 0 && !line.starts_with("    ") && !line.starts_with('\t') {
                let candidate = Parser::new_ext(line, options());
                if candidate.reference_definitions().iter().next().is_some() {
                    boundaries.push(offset);
                }
            }
            offset += line.len();
        }
    }
    if !boundaries.is_empty() {
        let mut normalized = content.to_string();
        boundaries.sort_unstable();
        boundaries.dedup();
        for offset in boundaries.into_iter().rev() {
            normalized.insert(offset, '\n');
        }
        return prepare_source(&normalized);
    }
    let definitions = parser
        .reference_definitions()
        .iter()
        .map(|(_, definition)| definition.span.clone())
        .collect::<Vec<_>>();
    let mut notes = Vec::<String>::new();
    for (event, _) in &events {
        if let Event::FootnoteReference(label) = event {
            if !notes.iter().any(|note| note == label.as_ref()) {
                notes.push(label.to_string());
            }
        }
    }
    let identity = stable_text_hash(content);
    let note_id = |label: &str| format!("{identity:x}-{:x}", stable_text_hash(label));
    // References are expanded below before their definitions are removed.
    // Keeping a definition inside a note's raw body changes its grammar when
    // the note is rendered independently from the rest of the document.
    let mut edits = definitions
        .into_iter()
        .map(|range| (range, String::new()))
        .collect::<Vec<_>>();
    for (index, (event, range)) in events.iter().enumerate() {
        match event {
            Event::FootnoteReference(label) => {
                let number = notes
                    .iter()
                    .position(|note| note == label.as_ref())
                    .unwrap()
                    + 1;
                edits.push((
                    range.clone(),
                    format!("[{number}](#note:{})", note_id(label)),
                ));
            }
            Event::Start(Tag::FootnoteDefinition(label))
                if notes.iter().any(|note| note == label.as_ref()) =>
            {
                let raw = &content[range.clone()];
                if let Some(end) = raw.find("]:") {
                    edits.push((
                        range.start..range.start + end + 2,
                        format!("[^{}]:", note_id(label)),
                    ));
                }
            }
            Event::Start(Tag::Link {
                dest_url,
                link_type: LinkType::Reference | LinkType::Collapsed | LinkType::Shortcut,
                ..
            }) => {
                let mut depth = 1usize;
                let mut next = index + 1;
                let mut label = String::new();
                while next < events.len() && depth > 0 {
                    match &events[next].0 {
                        Event::Start(_) => depth += 1,
                        Event::End(_) => depth -= 1,
                        Event::Text(text) | Event::Code(text) if depth > 0 => label.push_str(text),
                        _ => {}
                    }
                    next += 1;
                }
                edits.push((range.clone(), format!("[{label}](<{dest_url}>)")));
            }
            _ => {}
        }
    }
    edits.sort_by_key(|(range, _)| range.start);
    let mut output = String::new();
    let mut cursor = 0;
    for (range, replacement) in edits {
        if range.start < cursor {
            continue;
        }
        output.push_str(&content[cursor..range.start]);
        output.push_str(&replacement);
        cursor = range.end;
    }
    output.push_str(&content[cursor..]);
    output
}

fn references(content: &str) -> String {
    content
        .lines()
        .filter(|line| {
            let line = line.trim_start();
            line.starts_with('[') && line.contains("]:") && !line.starts_with("[^")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn blocks(
    content: &str,
    lines: &[parser::ParsedLine],
) -> Vec<ConversationMarkdownBlock> {
    let prepared = prepare_source(content);
    if prepared != content {
        return blocks(&prepared, &parser::parse_vault_document(&prepared).lines);
    }
    let events = Parser::new_ext(content, options())
        .into_offset_iter()
        .collect::<Vec<_>>();
    let note_numbers = events
        .iter()
        .enumerate()
        .filter_map(|(index, (event, _))| {
            let Event::Start(Tag::Link { dest_url, .. }) = event else {
                return None;
            };
            let id = dest_url.strip_prefix("#note:")?;
            let Event::Text(number) = &events.get(index + 1)?.0 else {
                return None;
            };
            Some((id.to_string(), number.to_string()))
        })
        .collect::<HashMap<_, _>>();
    let mut footnotes = Vec::new();
    let definitions = references(content);
    let with_definitions = |s: &str| {
        if definitions.is_empty() {
            s.trim_end().to_string()
        } else {
            format!("{}\n\n{definitions}", s.trim_end())
        }
    };
    let mut blocks = Vec::new();
    let mut index = 0;
    while index < events.len() {
        let (event, range) = &events[index];
        let Event::Start(tag) = event else {
            if matches!(event, Event::Rule) {
                blocks.push(ConversationMarkdownBlock::HorizontalRule);
            }
            index += 1;
            continue;
        };
        let mut depth = 1;
        let start = index;
        index += 1;
        while index < events.len() && depth > 0 {
            match events[index].0 {
                Event::Start(_) => depth += 1,
                Event::End(_) => depth -= 1,
                _ => {}
            }
            index += 1;
        }
        let raw_end = events[index.saturating_sub(1)].1.end;
        let end = range.start + content[range.start..raw_end].trim_end().len();
        let source = &content[range.start..end];
        let indices = || {
            lines
                .iter()
                .enumerate()
                .filter(|(_, line)| {
                    line.line_range.start < end && line.line_range.end > range.start
                })
                .map(|(i, _)| i)
                .collect::<Vec<_>>()
        };
        match tag {
            Tag::Paragraph => {
                if matches!(
                    events.get(start + 1).map(|x| &x.0),
                    Some(Event::Start(Tag::Image { .. }))
                ) && parser::parse_image(source.trim()).is_some()
                {
                    if let Some(first) = indices().first() {
                        blocks.push(ConversationMarkdownBlock::Image(*first));
                    }
                } else {
                    blocks.push(ConversationMarkdownBlock::Paragraph(with_definitions(
                        source,
                    )));
                }
            }
            Tag::Heading { level, .. } => blocks.push(ConversationMarkdownBlock::Heading {
                level: *level as u8,
                source: with_definitions(source),
            }),
            Tag::List(_) => blocks.push(ConversationMarkdownBlock::List(indices())),
            Tag::BlockQuote(_) => blocks.push(ConversationMarkdownBlock::Quote(indices())),
            Tag::Table(_) => blocks.push(ConversationMarkdownBlock::Table(indices())),
            Tag::CodeBlock(kind) => {
                let language = match kind {
                    // GFM also emits End(CodeBlock) at EOF. Do not promote a
                    // streaming SVG to a diagram until its real fence arrives.
                    CodeBlockKind::Fenced(language)
                        if language.eq_ignore_ascii_case("svg")
                            && !svg_preview::closed_fence(source) =>
                    {
                        String::new()
                    }
                    CodeBlockKind::Fenced(language) => language.to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                let body = events[start + 1..index - 1]
                    .iter()
                    .filter_map(|(e, _)| {
                        if let Event::Text(t) = e {
                            Some(t.as_ref())
                        } else {
                            None
                        }
                    })
                    .collect::<String>();
                blocks.push(ConversationMarkdownBlock::Code {
                    language,
                    body: body.strip_suffix('\n').unwrap_or(&body).to_string(),
                });
            }
            Tag::FootnoteDefinition(label) => {
                if let Some(number) = note_numbers.get(label.as_ref()) {
                    let body = source
                        .split_once("]:")
                        .map_or(source, |(_, body)| body)
                        .trim_start();
                    let body = body
                        .lines()
                        .enumerate()
                        .map(|(index, line)| {
                            if index == 0 {
                                line
                            } else {
                                line.strip_prefix("    ").unwrap_or(line)
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    footnotes.push(ConversationMarkdownBlock::Footnote {
                        anchor: label.to_string(),
                        number: number.clone(),
                        source: format!("{body}\n\n[↩](#ref:{label})"),
                    });
                }
            }
            _ => {}
        }
    }
    blocks.extend(footnotes);
    blocks
}

/// Top-level list items retain nested blocks and restart ordered markers at 1.
pub(super) fn list_items(source: &str) -> Vec<(String, String)> {
    let mut items = Vec::new();
    let mut depth = 0usize;
    let mut item_start = None;
    let mut ordered = false;
    for (event, range) in Parser::new_ext(source, options()).into_offset_iter() {
        match event {
            Event::Start(Tag::List(start)) => {
                if depth == 0 {
                    ordered = start.is_some();
                }
                depth += 1;
            }
            Event::End(TagEnd::List(_)) => {
                depth = depth.saturating_sub(1);
            }
            Event::Start(Tag::Item) if depth == 1 => item_start = Some(range.start),
            Event::End(TagEnd::Item) if depth == 1 => {
                if let Some(start) = item_start.take() {
                    let raw = &source[start..range.end];
                    let marker_end = raw.find(char::is_whitespace).unwrap_or(raw.len());
                    let indentation = marker_end + 1;
                    let mut body = raw[marker_end..]
                        .trim_start()
                        .lines()
                        .enumerate()
                        .map(|(i, line)| {
                            if i == 0 {
                                line
                            } else {
                                line.get(indentation..)
                                    .filter(|_| {
                                        line.as_bytes().iter().take(indentation).all(|b| *b == b' ')
                                    })
                                    .unwrap_or(line)
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    let marker = if body.starts_with("[x] ") || body.starts_with("[X] ") {
                        body = body[4..].to_string();
                        "☑".into()
                    } else if body.starts_with("[ ] ") {
                        body = body[4..].to_string();
                        "☐".into()
                    } else if ordered {
                        format!("{}.", items.len() + 1)
                    } else {
                        "•".into()
                    };
                    items.push((marker, body.trim_end().to_string()));
                }
            }
            _ => {}
        }
    }
    items
}

#[cfg(test)]
mod regressions {
    #[test]
    fn bare_file_runs_preserve_links_code_and_session_mentions() {
        use super::*;

        let source = concat!(
            "資料：20261219_SMB向け提案資料_ワイヤー_v4.html 20CFfEXi ",
            "https://example.com/a.html 20CFfEXi.md user@example.com ",
            "`見本_01.webp` [label.html](other.md) [[note.md]] [ignored.html](javascript:void)\n\n",
            "```\nignore.html\n```",
        );
        let pieces = inline_pieces(source);
        let ConversationInlinePiece::Text(text) = &pieces[0] else {
            panic!("expected prose")
        };
        assert_eq!(text.slug_candidates.len(), 1);
        assert_eq!(text.slug_candidates[0].slug, "20CFfEXi");
        assert_eq!(text.links.len(), 7, "{:?}", text.links);
        let mut end = 0;
        for link in &text.links {
            assert!(end <= link.hit_range.start);
            end = link.hit_range.end;
            let label = &text.text[link.hit_range.clone()];
            let style = if label == "見本_01.webp" {
                ConversationInlineStyle::CodeLink
            } else {
                ConversationInlineStyle::Link
            };
            assert!(text
                .runs
                .iter()
                .any(|run| run.range == link.hit_range && run.style == style));
        }
        assert_eq!(
            text.links[0].action,
            ConversationLinkAction::File("20261219_SMB向け提案資料_ワイヤー_v4.html".into())
        );
        assert_eq!(
            text.links[5].action,
            ConversationLinkAction::File("other.md".into())
        );
    }

    #[test]
    fn smoke_bold_transcript_runs_survive_selection_and_find_overlays() {
        let pieces = super::inline_pieces("Nested **child** and **bold explanation**.");
        let super::ConversationInlinePiece::Text(text) = &pieces[0] else {
            panic!("text")
        };
        let bold = text
            .runs
            .iter()
            .filter(|run| run.style == super::ConversationInlineStyle::Bold)
            .collect::<Vec<_>>();
        assert_eq!(bold.len(), 2);
        assert_eq!(&text.text[bold[0].range.clone()], "child");
        assert_eq!(&text.text[bold[1].range.clone()], "bold explanation");
        let highlights = bold
            .into_iter()
            .map(|run| {
                (
                    run.range.clone(),
                    gpui::HighlightStyle {
                        font_weight: Some(gpui::FontWeight::SEMIBOLD),
                        ..Default::default()
                    },
                )
            })
            .collect();
        let found = super::super::presentation::highlights_with_overlay(
            highlights,
            Some(0..text.text.len()),
            gpui::HighlightStyle {
                background_color: Some(gpui::rgba(0xffcc0033).into()),
                ..Default::default()
            },
        );
        let selected =
            super::super::presentation::highlights_with_selection(found, Some(0..text.text.len()));
        assert!(selected
            .iter()
            .filter(|(range, _)| text.text[range.clone()].contains("child")
                || text.text[range.clone()].contains("bold explanation"))
            .all(|(_, style)| style.font_weight == Some(gpui::FontWeight::SEMIBOLD)));
    }

    use super::*;
    #[test]
    fn footnote_backlinks_do_not_turn_trailing_reference_definitions_into_prose() {
        let source =
            "[docs][ref] and note[^note].\n\n[^note]: Note body.\n[ref]: https://example.com";
        let prepared = prepare_source(source);
        let document = parser::parse_vault_document(&prepared);
        let blocks = blocks(&prepared, &document.lines);
        let ConversationMarkdownBlock::Footnote { source, .. } = blocks.last().unwrap() else {
            panic!("note section");
        };
        let rendered = conversation_markdown_plain_text(source);
        assert!(!rendered.contains("[ref]:"));
        assert!(
            !rendered.contains("https://example.com"),
            "prepared={prepared:?}, note={source:?}, rendered={rendered:?}"
        );
        assert!(rendered.contains("Note body."));
        assert!(rendered.contains('↩'));
    }

    #[test]
    fn ses_86_footnotes_have_numbered_references_and_a_separate_notes_section() {
        let source = "Answer[^note].\n\n[^note]: A **note**.";
        let blocks = blocks(source, &parser::parse_vault_document(source).lines);
        let ConversationMarkdownBlock::Paragraph(first) = &blocks[0] else {
            panic!("paragraph");
        };
        let pieces = inline_pieces(first);
        let ConversationInlinePiece::Text(text) = &pieces[0] else {
            panic!("text");
        };
        assert_eq!(text.text, "Answer1.");
        assert_eq!(text.links.len(), 1);
        assert!(format!("{:?}", blocks.last().unwrap()).starts_with("Footnote"));
    }
    #[test]
    fn ses_23_and_85_list_items_keep_nested_blocks_and_count_from_one() {
        let items = list_items(
            "5. first\n\n   continuation\n\n   ```rust\n   let x = 1;\n   ```\n\n   - nested\n6. second",
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].0, "1.");
        assert!(items[0].1.contains("\ncontinuation\n"));
        assert!(items[0].1.contains("```rust\nlet x = 1;"));
        assert!(items[0].1.contains("- nested"));
        assert_eq!(items[1].0, "2.");
    }
    #[test]
    fn ses_91_code_addresses_use_web_host_rules() {
        for address in [
            "http://127.0.0.1:8080",
            "http://foo.internal",
            "mailto:a@b.c",
            "tel:123",
        ] {
            assert!(code_web_url(address).is_none(), "{address}");
        }
        assert_eq!(
            code_web_url("example.com/a:b"),
            Some("https://example.com/a:b".into())
        );
        assert!(code_web_url("http://localhost:8080").is_some());
    }
}
