//! Session slugs written in agent prose, shown as the sessions they name.
//!
//! Agents refer to sessions by the eight-character base62 slug the `chro` CLI
//! prints (`20CFfEXi`). Whether a word names a session is only known against
//! the live session list, so parsing records the slug-shaped candidates and
//! rendering resolves them: a word that names no session stays the text it was.

use std::ops::Range;

use backend_protocol::TaskId;

use super::markdown::{ranges_overlap, span_carries_prose};
use super::types::{
    ConversationInlineRun, ConversationInlineStyle, ConversationInlineText, ConversationLink,
    ConversationLinkAction,
};

const SESSION_SLUG_LEN: usize = 8;

/// Room held in the text for the agent logo painted over it. Text layout has no
/// inline images, so the logo sits on these spaces. Selection copy drops them.
pub(in crate::shell) const SESSION_MENTION_LOGO_SPACER: &str = "\u{2003}\u{2009}";

/// A slug-shaped word in an inline text, with its text range in that inline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct SessionSlugCandidate {
    pub(in crate::shell) range: Range<usize>,
    pub(in crate::shell) slug: String,
}

/// What a mention needs to know about the session it names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct SessionMentionTarget {
    pub(in crate::shell) task_id: TaskId,
    pub(in crate::shell) title: String,
    /// The executor when it has a logo to show; the mention reserves room for
    /// the logo only then.
    pub(in crate::shell) agent: Option<String>,
}

fn is_session_slug_shaped(text: &str) -> bool {
    text.len() == SESSION_SLUG_LEN && text.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// Every slug standing on its own in `text`: not part of a longer word, a path
/// segment, a hyphenated name or a file name. A sentence-ending period is
/// allowed, and Japanese prose may run straight into a slug.
fn session_slug_ranges(text: &str) -> Vec<Range<usize>> {
    let is_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if !is_word(bytes[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while bytes.get(index).copied().is_some_and(is_word) {
            index += 1;
        }
        let opens_alone = start
            .checked_sub(1)
            .is_none_or(|before| !matches!(bytes[before], b'.' | b'/' | b'\\' | b'-'));
        let closes_alone = match bytes.get(index) {
            Some(b'/' | b'\\' | b'-') => false,
            Some(b'.') => !bytes.get(index + 1).copied().is_some_and(is_word),
            _ => true,
        };
        if opens_alone && closes_alone && is_session_slug_shaped(&text[start..index]) {
            ranges.push(start..index);
        }
    }
    ranges
}

/// The slug candidates in one parsed span, as ranges in its visible text. An
/// agent also quotes slugs in code spans, where the whole span must be the
/// slug. Links, wikilinks and everything else that is not prose hold none.
pub(in crate::shell) fn span_slug_ranges(
    kind: parser::SpanKind,
    visible: &str,
) -> Vec<Range<usize>> {
    let mut ranges = if kind == parser::SpanKind::CodeText || span_carries_prose(kind) {
        session_slug_ranges(visible)
    } else {
        Vec::new()
    };
    if kind == parser::SpanKind::CodeText {
        ranges.retain(|range| range.len() == visible.len());
    }
    ranges
}

pub(in crate::shell) use crate::session_label::session_mention_label;

/// One candidate that named a session: where it was, and what replaces it.
struct ResolvedMention {
    source: Range<usize>,
    link: Range<usize>,
    label: Range<usize>,
    action: ConversationLinkAction,
}

/// Replace every candidate `directory` knows with its session's label, moving
/// runs and links onto the new text. A candidate it does not know stays the
/// text it was. A session outranks a file of the same name.
pub(in crate::shell) fn resolve_session_mentions(
    inline: ConversationInlineText,
    directory: impl Fn(&str) -> Option<SessionMentionTarget>,
) -> ConversationInlineText {
    let mut text = String::with_capacity(inline.text.len());
    let mut mentions = Vec::<ResolvedMention>::new();
    let mut cursor = 0;
    for candidate in &inline.slug_candidates {
        let Some(target) = directory(&candidate.slug) else {
            continue;
        };
        text.push_str(&inline.text[cursor..candidate.range.start]);
        let link_start = text.len();
        if target.agent.is_some() {
            text.push_str(SESSION_MENTION_LOGO_SPACER);
        }
        let label_start = text.len();
        text.push_str(&session_mention_label(&target.title, &candidate.slug));
        mentions.push(ResolvedMention {
            source: candidate.range.clone(),
            link: link_start..text.len(),
            label: label_start..text.len(),
            action: ConversationLinkAction::Session {
                task_id: target.task_id,
                agent: target.agent,
            },
        });
        cursor = candidate.range.end;
    }
    if mentions.is_empty() {
        return inline;
    }
    text.push_str(&inline.text[cursor..]);

    let moved = |offset: usize| {
        mentions
            .iter()
            .rev()
            .find(|mention| mention.source.end <= offset)
            .map_or(offset, |mention| {
                mention.link.end + offset - mention.source.end
            })
    };
    let mut runs = Vec::with_capacity(inline.runs.len() + mentions.len() * 2);
    for run in &inline.runs {
        let mut cursor = run.range.start;
        for mention in mentions
            .iter()
            .filter(|mention| ranges_overlap(&mention.source, &run.range))
        {
            if cursor < mention.source.start {
                runs.push(ConversationInlineRun {
                    range: moved(cursor)..moved(mention.source.start),
                    style: run.style,
                });
            }
            runs.push(ConversationInlineRun {
                range: mention.label.clone(),
                style: ConversationInlineStyle::Link,
            });
            cursor = mention.source.end;
        }
        if cursor < run.range.end {
            runs.push(ConversationInlineRun {
                range: moved(cursor)..moved(run.range.end),
                style: run.style,
            });
        }
    }
    let mut links = inline
        .links
        .iter()
        .filter(|link| {
            !mentions
                .iter()
                .any(|mention| ranges_overlap(&mention.source, &link.hit_range))
        })
        .map(|link| ConversationLink {
            hit_range: moved(link.hit_range.start)..moved(link.hit_range.end),
            action: link.action.clone(),
        })
        .collect::<Vec<_>>();
    links.extend(mentions.iter().map(|mention| ConversationLink {
        hit_range: mention.link.clone(),
        action: mention.action.clone(),
    }));
    links.sort_by_key(|link| link.hit_range.start);

    ConversationInlineText {
        text,
        runs,
        links,
        slug_candidates: Vec::new(),
    }
}

/// Selected text without the room held for mention logos.
pub(in crate::shell) fn without_session_mention_logo_room(text: &str) -> String {
    text.replace(SESSION_MENTION_LOGO_SPACER, "")
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::super::types::ConversationInlineStyle;
    use super::super::{conversation_inline_pieces, ConversationInlinePiece};
    use super::*;

    const TITLE: &str = "通話アプリの機能対照表を作る";

    fn target() -> SessionMentionTarget {
        SessionMentionTarget {
            task_id: TaskId::from(Uuid::from_u128(7)),
            title: TITLE.to_string(),
            agent: Some("CLAUDE_CODE".to_string()),
        }
    }

    fn directory(slug: &str) -> Option<SessionMentionTarget> {
        (slug == "20CFfEXi").then(target)
    }

    fn inline(source: &str) -> ConversationInlineText {
        match conversation_inline_pieces(source).remove(0) {
            ConversationInlinePiece::Text(text) => text,
            ConversationInlinePiece::Image { .. } => panic!("expected text"),
        }
    }

    fn resolved(source: &str) -> ConversationInlineText {
        resolve_session_mentions(inline(source), directory)
    }

    fn mentioned_tasks(text: &ConversationInlineText) -> Vec<TaskId> {
        text.links
            .iter()
            .filter_map(|link| match &link.action {
                ConversationLinkAction::Session { task_id, .. } => Some(*task_id),
                _ => None,
            })
            .collect()
    }

    fn matches_in(text: &str) -> Vec<&str> {
        session_slug_ranges(text)
            .into_iter()
            .map(|range| &text[range])
            .collect()
    }

    #[test]
    fn a_slug_stands_alone_in_prose() {
        assert_eq!(matches_in("20CFfEXi に作らせている"), ["20CFfEXi"]);
        assert_eq!(matches_in("委譲先は20CFfEXiです"), ["20CFfEXi"]);
        assert_eq!(
            matches_in("(20CFfEXi), abcdefgh!"),
            ["20CFfEXi", "abcdefgh"]
        );
        assert_eq!(matches_in("see 20CFfEXi."), ["20CFfEXi"]);
    }

    #[test]
    fn a_slug_shaped_part_of_a_longer_name_is_not_a_slug() {
        for text in [
            "20CFfEXi9",
            "20CFfEX",
            "x20CFfEXi",
            "_20CFfEXi",
            "20CFfEXi_",
            "2_CFfEXi",
            "/tmp/20CFfEXi/out.png",
            "tmp/20CFfEXi",
            "20CFfEXi/out",
            "a\\20CFfEXi",
            "20CFfEXi\\b",
            "my-20CFfEXi",
            "20CFfEXi-branch",
            "20CFfEXi.png",
            ".20CFfEXi",
        ] {
            assert_eq!(matches_in(text), Vec::<&str>::new(), "{text}");
        }
    }

    #[test]
    fn a_whole_slug_shape_is_eight_base62_characters() {
        assert!(is_session_slug_shaped("20CFfEXi"));
        assert!(!is_session_slug_shaped("20CFfEX"));
        assert!(!is_session_slug_shaped("20CFfEXi9"));
        assert!(!is_session_slug_shaped("20CF_EXi"));
        assert!(!is_session_slug_shaped("20CFfEXに"));
    }

    #[test]
    fn a_known_slug_reads_as_the_session_title() {
        let text = resolved("20CFfEXi に作らせている機能の対照表で確かめます。");

        assert_eq!(mentioned_tasks(&text), [target().task_id]);
        assert!(text.text.contains(TITLE));
        assert!(!text.text.contains("20CFfEXi"));
        assert!(text
            .text
            .ends_with(" に作らせている機能の対照表で確かめます。"));
    }

    #[test]
    fn the_link_covers_the_logo_room_and_only_the_label_is_styled() {
        let text = resolved("前 20CFfEXi 後");

        let link = &text.links[0];
        assert_eq!(link.hit_range.start, "前 ".len());
        assert_eq!(
            &text.text[link.hit_range.clone()],
            format!("{SESSION_MENTION_LOGO_SPACER}{TITLE}")
        );
        let runs = text
            .runs
            .iter()
            .map(|run| (&text.text[run.range.clone()], run.style))
            .collect::<Vec<_>>();
        assert_eq!(
            runs,
            [
                ("前 ", ConversationInlineStyle::Body),
                (TITLE, ConversationInlineStyle::Link),
                (" 後", ConversationInlineStyle::Body),
            ]
        );
    }

    #[test]
    fn a_session_with_no_logo_reserves_no_room_for_one() {
        let text = resolve_session_mentions(inline("20CFfEXi"), |_| {
            Some(SessionMentionTarget {
                agent: None,
                ..target()
            })
        });

        assert_eq!(text.text, TITLE);
        assert_eq!(text.links[0].hit_range, 0..TITLE.len());
    }

    #[test]
    fn a_slug_in_a_code_span_is_a_mention_without_the_chip() {
        let text = resolved("委譲先は `20CFfEXi` です");

        assert_eq!(mentioned_tasks(&text), [target().task_id]);
        assert!(!text.text.contains("20CFfEXi"));
        assert!(text
            .runs
            .iter()
            .all(|run| run.style != ConversationInlineStyle::Code));
    }

    #[test]
    fn a_session_outranks_a_file_of_the_same_name() {
        let text = resolve_session_mentions(inline("`Makefile`"), |slug| {
            (slug == "Makefile").then(target)
        });

        assert_eq!(mentioned_tasks(&text), [target().task_id]);
        assert_eq!(text.links.len(), 1);
    }

    #[test]
    fn a_code_span_holding_more_than_a_slug_is_left_alone() {
        let text = resolved("`git show 20CFfEXi`");

        assert_eq!(mentioned_tasks(&text), []);
        assert_eq!(text.text, "git show 20CFfEXi");
    }

    #[test]
    fn a_word_that_names_no_session_stays_as_written() {
        let text = resolved("Markdown rendering of 9zzzzzzQ stays put");

        assert_eq!(mentioned_tasks(&text), []);
        assert_eq!(text.text, "Markdown rendering of 9zzzzzzQ stays put");
    }

    #[test]
    fn a_slug_inside_a_path_or_address_stays_as_written() {
        let source = "see /tmp/20CFfEXi/out.png and https://example.com/20CFfEXi";
        let text = resolved(source);

        assert_eq!(mentioned_tasks(&text), []);
        assert_eq!(text.text, source);
    }

    #[test]
    fn a_slug_an_agent_linked_stays_that_link() {
        for source in ["[20CFfEXi](https://example.com)", "[[20CFfEXi]]"] {
            let text = resolved(source);

            assert_eq!(mentioned_tasks(&text), [], "{source}");
            assert_eq!(text.text, "20CFfEXi", "{source}");
        }
    }

    #[test]
    fn links_after_a_mention_keep_pointing_at_their_text() {
        let text = resolved("20CFfEXi と https://example.com/a を見る");

        let external = text
            .links
            .iter()
            .find(|link| matches!(link.action, ConversationLinkAction::External(_)))
            .expect("the address stays a link");
        assert_eq!(
            &text.text[external.hit_range.clone()],
            "https://example.com/a"
        );
    }

    #[test]
    fn several_mentions_and_formatting_resolve_together() {
        let text = resolved("**20CFfEXi** と `20CFfEXi`");

        assert_eq!(mentioned_tasks(&text).len(), 2);
        assert_eq!(text.text.matches(TITLE).count(), 2);
        for run in &text.runs {
            assert!(text.text.get(run.range.clone()).is_some());
        }
    }

    #[test]
    fn with_an_empty_directory_every_candidate_stays_plain_text() {
        let original = inline("20CFfEXi に作らせている");
        assert_eq!(original.slug_candidates.len(), 1);

        let text = resolve_session_mentions(original.clone(), |_| None);

        assert_eq!(text.text, original.text);
        assert_eq!(text.runs, original.runs);
        assert_eq!(mentioned_tasks(&text), []);
    }

    #[test]
    fn a_short_title_is_kept_whole() {
        assert_eq!(
            session_mention_label("受信箱の案", "20CFfEXi"),
            "受信箱の案"
        );
        let exactly_full = "あ".repeat(24);
        assert_eq!(
            session_mention_label(&exactly_full, "20CFfEXi"),
            exactly_full
        );
    }

    #[test]
    fn a_long_title_is_cut_to_its_opening_words() {
        let label = session_mention_label(
            "スマホ通話アプリの画面モックと機能対照表を二つの製品から作る",
            "20CFfEXi",
        );

        assert!(label.ends_with('…'));
        assert!(label.chars().count() <= 25);
        assert!(label.starts_with("スマホ通話アプリの画面モック"));
    }

    #[test]
    fn a_cut_does_not_leave_a_space_before_the_ellipsis() {
        let title = format!("{} and more words after the cut", "a".repeat(23));

        assert_eq!(
            session_mention_label(&title, "20CFfEXi"),
            format!("{}…", "a".repeat(23))
        );
    }

    #[test]
    fn a_title_written_over_several_lines_reads_as_one_line() {
        assert_eq!(
            session_mention_label("一行目\n二行目", "20CFfEXi"),
            "一行目 二行目"
        );
    }

    #[test]
    fn copying_a_mention_keeps_its_words_and_drops_the_logo_room() {
        let text = resolved("前 20CFfEXi 後");

        assert_eq!(
            without_session_mention_logo_room(&text.text),
            format!("前 {TITLE} 後")
        );
    }

    #[test]
    fn an_untitled_session_falls_back_to_its_slug() {
        assert_eq!(session_mention_label("  ", "20CFfEXi"), "20CFfEXi");
    }
}
