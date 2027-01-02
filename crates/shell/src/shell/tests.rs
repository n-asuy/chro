use super::browser::normalize_browser_url;
use super::{
    activity_group_summary, activity_runs, approval_hover_geometry, approval_hover_opacity,
    approval_question_spring_progress, approval_question_transition_height,
    approval_selection_boundary, approval_selection_boundary_values, archive_press_scale,
    bare_external_links, changed_slice_range, command_preview, composer_popover_empty_message,
    composer_trigger, composer_trigger_at, confirmation_key_action, conversation_anchor_end_space,
    conversation_find_matches, conversation_fork_origin_state, conversation_inline_pieces,
    conversation_links, conversation_markdown_blocks, conversation_markdown_image_state,
    conversation_markdown_plain_text, conversation_markdown_width, conversation_nav_label,
    conversation_quote_source, conversation_table_columns, conversation_table_natural_columns,
    conversation_table_rows, conversation_tool_link_action, decode_image_data_url,
    derive_pending_task_title, empty_excalidraw_document, file_tree_storage_key,
    format_work_duration, hydration_empty_state_copy, image_mime_type, infer_task_title,
    insert_composer_atom_space, is_compact_system_annotation, is_diff_image_path,
    is_direct_binary_view_path, is_excalidraw_document, is_image_path, is_markdown_path,
    is_pdf_path, is_video_path, looks_like_conversation_file_path, match_global_workspace_shortcut,
    match_workspace_leader, message_action_transition_opacity, next_conversation_find_index,
    normalize_conversation_chapter_headings, normalize_conversation_file_path_href,
    normalized_excalidraw_document, optimistic_conversation_entry, optimistic_new_task_row,
    parse_excalidraw_ipc_document, place_pointer_overlay, preserve_code_line_whitespace,
    prompt_queue_may_auto_dispatch, remove_composer_trigger, replace_composer_trigger_range,
    resolve_diff_reveal_path, resolve_markdown_image_urls, right_panel_segment_key_action,
    run_has_user_message, run_with_model_info, safe_external_url, secondary_shortcut_on,
    send_now_poll, send_now_start, shell_command_spans, shimmer_highlights,
    skill_matches_panel_filters, skill_tree_path, source_control_tree_mode,
    split_composer_file_path, strip_file_line_column_suffix, tasks_with_ui_overlays,
    thinking_shimmer_color, thinking_toggle_key, tool_action_label, tool_should_default_expand,
    tool_status_detail, tool_status_in_turn, tree_path_contains_hidden, work_section_heading,
    work_section_summary, ActivityRunKind, ApprovalRowGeometry, ApprovalSelectionBoundaryKind,
    ComposerPopoverView, ConfirmationButton, ConfirmationKeyAction, ConversationInlinePiece,
    ConversationInlineStyle, ConversationInlineText, ConversationLinkAction,
    ConversationListContent, ConversationMarkdownBlock, ConversationMarkdownDocument,
    ConversationMarkdownImage, ConversationRowProjection, DiffRevealRequest, DiffRevealSettler,
    ExecutionOptionsState, GlobalWorkspaceShortcut, Locale, PendingPromptPhase, PendingPromptState,
    PendingTaskOverlay, ResolvedLocalImage, ReviewChangeKind, ReviewFileRow, RichConversationRow,
    RichConversationRowKind, RightPanelSegmentKeyAction, SendNowPoll, SendNowStart,
    SessionActivity, SessionOutcome, ShellToken, SkillsProviderFilter, SkillsScopeFilter,
    CONTENT_MAX_WIDTH, CONVERSATION_LIST_OVERDRAW, CONVERSATION_MESSAGE_PADDING_X,
    MARKDOWN_MAX_WIDTH, PANE_CARD_RADIUS, PANE_GAP, TAB_BAR_HEIGHT, TAB_HEIGHT, TAB_MAX_WIDTH,
    TAB_MIN_WIDTH, TOP_BAR_HEIGHT,
};
use super::{editor_reveal_offset, line_start_utf16, T};

use crate::hydration::HydrationState;
use crate::services::{ComposerSuggestionKind, ImageMetadataState};
use ::workspace::TabId;
use chrono::{TimeZone, Utc};
use gpui::{px, ListAlignment, ListOffset, ListState};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;
use uuid::Uuid;

fn assistant_row(content: &str) -> RichConversationRow {
    let entry = backend_protocol::DisplayEntry {
        key: "entry-0".into(),
        run_id: backend_protocol::RunId::from_uuid(Uuid::nil()),
        source_index: 0,
        kind: backend_protocol::DisplayEntryKind::Stdout(content.into()).into(),
        wire: serde_json::json!({"content": content}).into(),
    };
    RichConversationRow {
        group_key: "group-0".into(),
        kind: RichConversationRowKind::Entry {
            entry: std::sync::Arc::new(entry),
            show_actions: false,
            allow_fork: false,
            turn_timestamp: None,
        },
        search_text: content.into(),
        spacing_after: 0.0,
    }
}

#[test]
fn conversation_list_projection_equality_ignores_arc_identity_but_not_content() {
    let first = ConversationListContent(std::sync::Arc::new(vec![assistant_row("streamed")]));
    let equal_projection =
        ConversationListContent(std::sync::Arc::new(vec![assistant_row("streamed")]));
    let changed_projection =
        ConversationListContent(std::sync::Arc::new(vec![assistant_row("streamed more")]));

    assert!(
        first == equal_projection,
        "rebuilding an equivalent Arc must not dirty the conversation child view"
    );
    assert!(
        first != changed_projection,
        "a streaming content change must still invalidate the conversation child view"
    );
}

#[test]
fn an_in_flight_prompt_projects_into_the_one_conversation_renderer() {
    let tab_id = TabId::new();
    let entry = optimistic_conversation_entry(
        tab_id,
        backend_protocol::RunId::from_uuid(Uuid::nil()),
        "  ship it  ",
        chrono::Utc::now(),
    );

    assert!(
        entry.is_user_message(),
        "an in-flight prompt must reach the renderer as a user message entry"
    );

    let groups = backend_protocol::group_conversation_entries(std::slice::from_ref(&entry));
    let user_entry = groups
        .first()
        .and_then(|group| group.user_entry.as_ref())
        .expect("the optimistic entry groups as the turn's user message");
    assert_eq!(
        user_entry
            .normalized()
            .map(|normalized| normalized.content.as_str()),
        Some("  ship it  ")
    );

    let materialized = backend_protocol::display_entries_from_log_document(
        backend_protocol::RunId::from_uuid(Uuid::from_u128(7)),
        &[serde_json::json!({
            "type": "NORMALIZED_ENTRY",
            "content": {"type": {"type": "user_message"}, "content": "  ship it  "}
        })],
    );
    assert_eq!(
        entry.wire, materialized[0].wire,
        "the optimistic projection must be indistinguishable from the echoed message"
    );
}

#[test]
fn conversation_changed_slice_range_remeasures_only_mutated_rows() {
    assert_eq!(
        changed_slice_range(&["settled", "old", "tail"], &["settled", "new", "tail"]),
        Some(1..2)
    );
    assert_eq!(
        changed_slice_range(&["settled", "tail"], &["settled", "streaming", "tail"]),
        Some(1..2)
    );
    assert_eq!(changed_slice_range(&["same"], &["same"]), None);
}

#[test]
fn compact_command_preview_hides_the_transport_shell() {
    assert_eq!(
        command_preview(r#"$ /bin/zsh -lc "rg --files | sed -n '1,20p'""#),
        Some("rg --files | sed -n '1,20p'".into())
    );
    assert_eq!(
        command_preview("cargo test -p app"),
        Some("cargo test -p app".into())
    );
    assert_eq!(
        command_preview("/bin/zsh -lc 'cargo check -p app'"),
        Some("cargo check -p app".into())
    );
    assert!(is_compact_system_annotation(" Context compacted "));
    assert!(!is_compact_system_annotation("Run with gpt-5"));
}

#[test]
fn work_section_titles_report_elapsed_time_once_the_run_settles() {
    use std::time::Duration;

    assert_eq!(
        work_section_summary(true, Some(Duration::from_secs(19)), Locale::En),
        "Working"
    );
    assert_eq!(
        work_section_summary(false, Some(Duration::from_secs(19)), Locale::En),
        "Worked for 19s"
    );
    assert_eq!(work_section_summary(false, None, Locale::En), "Worked");
    assert_eq!(
        work_section_summary(false, Some(Duration::from_secs(19)), Locale::Ja),
        "作業時間 19s"
    );
    assert_eq!(
        work_section_summary(false, Some(Duration::from_millis(400)), Locale::Ja),
        "作業時間 <1s"
    );

    // While the steps are listed, the newest one is the last row of the
    // list, so the heading must not repeat it above the older steps.
    let latest = Some("$ cargo test");
    assert_eq!(
        work_section_heading(true, true, latest, None, Locale::En),
        "Working"
    );
    assert_eq!(
        work_section_heading(true, true, latest, None, Locale::Ja),
        "作業中"
    );
    // Folded, the heading is the only line left to show what is happening.
    assert_eq!(
        work_section_heading(true, false, latest, None, Locale::En),
        "$ cargo test"
    );
    assert_eq!(
        work_section_heading(true, false, None, None, Locale::En),
        "Working"
    );
    assert_eq!(
        work_section_heading(
            false,
            false,
            latest,
            Some(Duration::from_secs(19)),
            Locale::En
        ),
        "Worked for 19s"
    );

    // A step too fast to round to a second still took some time.
    assert_eq!(format_work_duration(Duration::from_millis(400)), "<1s");
    assert_eq!(format_work_duration(Duration::from_secs(59)), "59s");
    assert_eq!(format_work_duration(Duration::from_secs(60)), "1m");
    assert_eq!(format_work_duration(Duration::from_secs(90)), "1m 30s");
    assert_eq!(format_work_duration(Duration::from_secs(3_600)), "1h");
    assert_eq!(format_work_duration(Duration::from_secs(3_780)), "1h 3m");
}

#[test]
fn work_sections_group_consecutive_tool_calls_and_keep_thoughts_apart() {
    let run_id = backend_protocol::RunId::from_uuid(uuid::Uuid::nil());
    let entry = |source_index: usize, entry_type| backend_protocol::DisplayEntry {
        key: format!("step-{source_index}"),
        run_id,
        source_index,
        kind: backend_protocol::DisplayEntryKind::Normalized(Box::new(
            backend_protocol::NormalizedEntry {
                timestamp: None,
                entry_type,
                content: String::new(),
                metadata: None,
            },
        ))
        .into(),
        wire: serde_json::Value::Null.into(),
    };
    let tool = || backend_protocol::NormalizedEntryType::ToolUse {
        tool_name: "tool".into(),
        action_type: Box::new(backend_protocol::ActionType::CommandRun {
            command: "ls".into(),
            description: None,
            result: None,
        }),
        status: backend_protocol::NormalizedToolStatus::Success,
    };
    let entries = vec![
        entry(0, backend_protocol::NormalizedEntryType::Thinking),
        entry(1, tool()),
        entry(2, tool()),
        entry(3, backend_protocol::NormalizedEntryType::Thinking),
        entry(4, backend_protocol::NormalizedEntryType::Thinking),
        entry(5, tool()),
    ];

    let runs = activity_runs(&entries);
    assert_eq!(
        runs.iter()
            .map(|run| (run.kind, run.start, run.end))
            .collect::<Vec<_>>(),
        vec![
            (ActivityRunKind::Thought, 0, 1),
            (ActivityRunKind::Tools, 1, 3),
            (ActivityRunKind::Thought, 3, 4),
            (ActivityRunKind::Thought, 4, 5),
            (ActivityRunKind::Tools, 5, 6),
        ]
    );
    assert!(activity_runs(&[]).is_empty());
}

#[test]
fn shell_command_spans_color_the_program_its_numbers_and_its_arguments() {
    let command = "git log --oneline -5";
    let spans = shell_command_spans(command)
        .into_iter()
        .map(|(range, token)| (&command[range], token))
        .collect::<Vec<_>>();
    assert_eq!(
        spans,
        vec![
            ("git", ShellToken::Program),
            ("log", ShellToken::Argument),
            ("--oneline", ShellToken::Argument),
            ("-5", ShellToken::Number),
        ]
    );

    // Each pipeline stage starts a new program; the separators stay unpainted.
    let piped = "cat a.txt | grep -n 3 && echo done";
    let spans = shell_command_spans(piped)
        .into_iter()
        .map(|(range, token)| (&piped[range], token))
        .collect::<Vec<_>>();
    assert_eq!(
        spans,
        vec![
            ("cat", ShellToken::Program),
            ("a.txt", ShellToken::Argument),
            ("grep", ShellToken::Program),
            ("-n", ShellToken::Argument),
            ("3", ShellToken::Number),
            ("echo", ShellToken::Program),
            ("done", ShellToken::Argument),
        ]
    );
    assert!(shell_command_spans("   ").is_empty());
}

#[test]
fn activity_groups_use_count_summaries() {
    let run_id = backend_protocol::RunId::from_uuid(uuid::Uuid::nil());
    let entry = |source_index, action_type| backend_protocol::DisplayEntry {
        key: format!("activity-{source_index}"),
        run_id,
        source_index,
        kind: backend_protocol::DisplayEntryKind::Normalized(Box::new(
            backend_protocol::NormalizedEntry {
                timestamp: None,
                entry_type: backend_protocol::NormalizedEntryType::ToolUse {
                    tool_name: "tool".into(),
                    action_type: Box::new(action_type),
                    status: backend_protocol::NormalizedToolStatus::Success,
                },
                content: String::new(),
                metadata: None,
            },
        ))
        .into(),
        wire: serde_json::Value::Null.into(),
    };
    let command = backend_protocol::ActionType::CommandRun {
        command: "cargo test".into(),
        description: None,
        result: None,
    };
    let entries = vec![
        entry(0, command.clone()),
        entry(1, command.clone()),
        entry(
            2,
            backend_protocol::ActionType::FileRead {
                path: "src/main.rs".into(),
            },
        ),
    ];

    let label = |live, locale| {
        activity_group_summary(&entries, live, locale)
            .map(|label| (label.verb, label.detail))
            .unwrap()
    };
    assert_eq!(
        label(false, Locale::En),
        ("Ran".into(), "2 commands · 1 file read".into())
    );
    assert_eq!(
        label(false, Locale::Ja),
        (
            "実行済み".into(),
            "コマンド 2 件 · ファイル読み込み 1 件".into()
        )
    );

    // A live turn whose listed steps have all finished (the agent is thinking
    // about its next move) narrates them as done, matching each "Ran" row.
    let finished = vec![entry(0, command.clone()), entry(1, command.clone())];
    assert_eq!(
        activity_group_summary(&finished, true, Locale::En).map(|label| label.verb),
        Some("Ran".into())
    );
    let mut in_flight = finished.clone();
    if let backend_protocol::DisplayEntryKind::Normalized(normalized) =
        std::sync::Arc::make_mut(&mut in_flight[1].kind)
    {
        if let backend_protocol::NormalizedEntryType::ToolUse { status, .. } =
            &mut normalized.entry_type
        {
            *status = backend_protocol::NormalizedToolStatus::Created;
        }
    }
    assert_eq!(
        activity_group_summary(&in_flight, true, Locale::En).map(|label| label.verb),
        Some("Running".into())
    );
    // A step left unfinished by a run that has ended is not running any more.
    assert_eq!(
        activity_group_summary(&in_flight, false, Locale::En).map(|label| label.verb),
        Some("Ran".into())
    );
    // Each row of a finished turn reads the same way as its heading.
    let running = backend_protocol::NormalizedToolStatus::Created;
    assert_eq!(tool_status_in_turn(&running, true), running);
    assert_eq!(
        tool_status_in_turn(&running, false),
        backend_protocol::NormalizedToolStatus::Success
    );
    let waiting = backend_protocol::NormalizedToolStatus::PendingApproval {
        approval_id: "a".into(),
        requested_at: String::new(),
        timeout_at: String::new(),
    };
    assert_eq!(tool_status_in_turn(&waiting, true), waiting);
    assert_eq!(
        tool_status_in_turn(&waiting, false),
        backend_protocol::NormalizedToolStatus::TimedOut
    );
    let failed = backend_protocol::NormalizedToolStatus::Failed;
    assert_eq!(tool_status_in_turn(&failed, false), failed);
    let done = backend_protocol::NormalizedToolStatus::Success;
    let pending = backend_protocol::NormalizedToolStatus::Created;
    assert_eq!(
        tool_action_label(&command, "Bash", &done, Locale::En),
        "Ran"
    );
    assert_eq!(
        tool_action_label(&command, "Bash", &done, Locale::Ja),
        "実行"
    );
    assert_eq!(
        tool_action_label(&command, "Bash", &pending, Locale::En),
        "Running"
    );
}

#[test]
fn conversation_row_projection_reuses_only_identical_stream_content() {
    let run_id = backend_protocol::RunId::from_uuid(uuid::Uuid::nil());
    let entry = |content: &str| backend_protocol::DisplayEntry {
        key: "entry-0".into(),
        run_id,
        source_index: 0,
        kind: backend_protocol::DisplayEntryKind::Stdout(content.into()).into(),
        wire: serde_json::json!({"content": content}).into(),
    };
    let original = entry("partial");
    let projection = ConversationRowProjection::new(
        std::sync::Arc::new(vec![original.clone()]),
        0,
        true,
        None,
        std::sync::Arc::new(Vec::new()),
    );

    assert!(projection.matches(&std::sync::Arc::new(vec![original]), 0, true, None));
    assert!(
        !projection.matches(
            &std::sync::Arc::new(vec![entry("partial plus delta")]),
            0,
            true,
            None
        ),
        "same-key streaming replacements must rebuild their affected projection"
    );
    assert!(
        !projection.matches(&std::sync::Arc::new(vec![entry("partial")]), 0, false, None),
        "fork affordance changes are part of the render projection"
    );
    assert!(projection.matches(&projection.entries, 0, true, None));
    let mut metadata_only = projection.entries.as_ref().clone();
    std::sync::Arc::make_mut(&mut metadata_only[0].wire)["future_metadata"] =
        serde_json::json!({"retained": true});
    assert!(!projection.matches(&std::sync::Arc::new(metadata_only), 0, true, None));
    assert!(
        !projection.matches(&projection.entries, 1, true, None),
        "card tail changes must not reuse the full transcript's rows"
    );
    assert!(
        !projection.matches(&projection.entries, 0, true, Some(1)),
        "an automation timeline arranges the same entries into other rows"
    );
}

fn timed_user_row(turn: usize, timestamp: Option<&str>) -> RichConversationRow {
    let entry = backend_protocol::DisplayEntry {
        key: format!("user-{turn}"),
        run_id: backend_protocol::RunId::from_uuid(Uuid::nil()),
        source_index: turn,
        kind: backend_protocol::DisplayEntryKind::Normalized(Box::new(
            backend_protocol::NormalizedEntry {
                timestamp: timestamp.map(str::to_string),
                entry_type: backend_protocol::NormalizedEntryType::UserMessage,
                content: format!("Prompt {turn}"),
                metadata: None,
            },
        ))
        .into(),
        wire: serde_json::Value::Null.into(),
    };
    RichConversationRow {
        group_key: format!("turn-{turn}"),
        kind: RichConversationRowKind::User(std::sync::Arc::new(entry)),
        search_text: String::new(),
        spacing_after: 0.0,
    }
}

#[test]
fn a_time_line_opens_each_stretch_of_the_conversation() {
    use super::conversation::{turn_top_row, with_turn_times};

    let rows = with_turn_times(vec![
        timed_user_row(0, Some("2026-11-17T12:00:00Z")),
        assistant_row("answer"),
        // Half an hour later: the same stretch.
        timed_user_row(1, Some("2026-11-17T12:30:00Z")),
        assistant_row("answer"),
        // No readable time: no line, and the gap is still measured from 12:30.
        timed_user_row(2, None),
        // Ninety minutes after the last timed request: a new stretch.
        timed_user_row(3, Some("2026-11-17T14:00:00Z")),
    ]);
    let kinds = rows
        .iter()
        .map(|row| match &row.kind {
            RichConversationRowKind::TurnTime(timestamp) => format!("time {timestamp}"),
            RichConversationRowKind::User(entry) => entry.key.clone(),
            _ => "other".to_string(),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        [
            "time 2026-11-17T12:00:00Z",
            "user-0",
            "other",
            "user-1",
            "other",
            "user-2",
            "time 2026-11-17T14:00:00Z",
            "user-3",
        ]
    );
    // A request scrolls into view together with the time above it.
    assert_eq!(turn_top_row(&rows, 1), 0);
    assert_eq!(turn_top_row(&rows, 3), 3);
    assert_eq!(turn_top_row(&rows, 7), 6);
    assert_eq!(turn_top_row(&rows, 0), 0);
}

#[test]
fn conversation_navigation_uses_rendered_row_positions_and_retains_its_allocation() {
    use std::sync::Arc;

    let mut rows = vec![assistant_row("output before the first prompt")];
    let mut expected = Vec::new();
    for turn in 0..1_000 {
        let content =
            format!("<context>\n<file path=\"src/main.rs\" />\n</context>\n\nPrompt {turn}\nmore");
        let entry = Arc::new(backend_protocol::DisplayEntry {
            key: format!("user-{turn}"),
            run_id: backend_protocol::RunId::from_uuid(Uuid::nil()),
            source_index: turn,
            kind: backend_protocol::DisplayEntryKind::Normalized(Box::new(
                backend_protocol::NormalizedEntry {
                    timestamp: None,
                    entry_type: backend_protocol::NormalizedEntryType::UserMessage,
                    content,
                    metadata: None,
                },
            ))
            .into(),
            wire: serde_json::Value::Null.into(),
        });
        expected.push((rows.len(), format!("Prompt {turn}")));
        rows.push(RichConversationRow {
            group_key: format!("turn-{turn}"),
            kind: RichConversationRowKind::User(entry),
            search_text: String::new(),
            spacing_after: 0.0,
        });
        // Navigation follows actual virtual rows, including every block of
        // an answer and collapsed activity groups, rather than entry counts.
        rows.extend((0..turn % 4 + 1).map(|_| assistant_row("answer block")));
        rows.push(RichConversationRow {
            group_key: format!("turn-{turn}"),
            kind: RichConversationRowKind::ThinkingSteps {
                key: format!("activity-{turn}"),
                entries: Vec::new(),
                live: false,
                awaiting_approval: false,
                label: None,
            },
            search_text: String::new(),
            spacing_after: 0.0,
        });
    }
    let rows = Arc::new(rows);
    let projection =
        ConversationRowProjection::new(Arc::new(Vec::new()), 0, true, None, rows.clone());
    let first = projection.nav_items();
    assert_eq!(first.len(), expected.len());
    for (actual, expected) in first.iter().zip(&expected) {
        assert_eq!(
            (actual.row, actual.prompt.as_str()),
            (expected.0, expected.1.as_str())
        );
    }
    assert_eq!(projection.rows.len(), 4_501);
    let mut rebuilt = 0;
    for _ in 0..241 {
        let next = projection.nav_items();
        rebuilt += usize::from(!Arc::ptr_eq(&first, &next));
        assert!(Arc::ptr_eq(&projection.rows, &rows));
    }
    assert_eq!(
        rebuilt, 0,
        "a resize must allocate zero navigation snapshots"
    );
}

fn normalized_row(
    key: &str,
    entry_type: backend_protocol::NormalizedEntryType,
    content: &str,
) -> RichConversationRow {
    let entry = std::sync::Arc::new(backend_protocol::DisplayEntry {
        key: key.into(),
        run_id: backend_protocol::RunId::from_uuid(Uuid::nil()),
        source_index: 0,
        kind: backend_protocol::DisplayEntryKind::Normalized(Box::new(
            backend_protocol::NormalizedEntry {
                timestamp: None,
                entry_type: entry_type.clone(),
                content: content.into(),
                metadata: None,
            },
        ))
        .into(),
        wire: serde_json::Value::Null.into(),
    });
    let kind = if matches!(
        entry_type,
        backend_protocol::NormalizedEntryType::UserMessage
    ) {
        RichConversationRowKind::User(entry)
    } else {
        RichConversationRowKind::Entry {
            entry,
            show_actions: false,
            allow_fork: false,
            turn_timestamp: None,
        }
    };
    RichConversationRow {
        group_key: key.into(),
        kind,
        search_text: content.into(),
        spacing_after: 0.0,
    }
}

#[test]
fn conversation_navigation_previews_each_turns_final_answer() {
    use backend_protocol::NormalizedEntryType as Kind;
    use std::sync::Arc;

    let rows = vec![
        normalized_row("a0", Kind::AssistantMessage, "Before any prompt"),
        normalized_row("u1", Kind::UserMessage, "Review the change"),
        normalized_row("a1", Kind::AssistantMessage, "Looking at the diff first."),
        assistant_row("tool output"),
        normalized_row(
            "a2",
            Kind::AssistantMessage,
            "## Findings\n\n- **Medium**: `handlers.rs` still calls it.\n",
        ),
        normalized_row("u2", Kind::UserMessage, "Fix it"),
        assistant_row("tool output"),
    ];
    let projection =
        ConversationRowProjection::new(Arc::new(Vec::new()), 0, true, None, Arc::new(rows));
    let turns = projection.nav_items();

    assert_eq!(
        turns
            .iter()
            .map(|turn| (turn.row, turn.prompt.as_str()))
            .collect::<Vec<_>>(),
        vec![(1, "Review the change"), (5, "Fix it")]
    );
    assert_eq!(
        turns[0].reply_preview(),
        "Findings\nMedium: handlers.rs still calls it."
    );
    assert_eq!(turns[1].reply_preview(), "", "a turn without an answer yet");
}

#[test]
fn secondary_shortcut_uses_the_platform_modifier_label() {
    use ui_core::host::Platform;
    assert_eq!(secondary_shortcut_on(Platform::Mac, "Enter"), "⌘Enter");
    for platform in [Platform::Windows, Platform::Linux, Platform::Web] {
        assert_eq!(secondary_shortcut_on(platform, "Enter"), "Ctrl+Enter");
    }
}

#[test]
fn startup_empty_state_copy_is_shared_by_visual_and_native_trees() {
    assert_eq!(
        hydration_empty_state_copy(&HydrationState::Ready, Locale::Ja),
        (
            "何をしますか？",
            "ファイルを添付したり、/ でスキルを選んだりできます。",
        )
    );
    assert_eq!(
        hydration_empty_state_copy(&HydrationState::ShellOnly, Locale::En),
        ("Starting Chro", "Preparing local services")
    );
    assert_eq!(
        hydration_empty_state_copy(&HydrationState::LoadingMetadata, Locale::En),
        ("Loading workspace", "Connecting to the local backend")
    );
    assert_eq!(
        hydration_empty_state_copy(&HydrationState::MetadataReady, Locale::En),
        ("Preparing session", "Workspace metadata is ready")
    );
    assert_eq!(
        hydration_empty_state_copy(&HydrationState::Degraded("offline".into()), Locale::En),
        (
            "Backend unavailable",
            "You can keep this tab open and retry after the local service recovers"
        )
    );
}

#[test]
fn shared_overlay_and_segment_hosts_cover_flip_clamp_and_keyboard_paths() {
    let placement = place_pointer_overlay(800.0, 600.0, 790.0, 590.0, 208.0, 222.0);
    assert_eq!(placement.side, ui_core::OverlaySide::Top);
    assert!(placement.flipped);
    assert_eq!(placement.x, 584.0);
    assert!(placement.clamped_x);
    assert_eq!(placement.y, 368.0);

    assert_eq!(
        right_panel_segment_key_action("arrowleft"),
        RightPanelSegmentKeyAction::Move(ui_core::SegmentedFocusCommand::Previous)
    );
    assert_eq!(
        right_panel_segment_key_action("end"),
        RightPanelSegmentKeyAction::Move(ui_core::SegmentedFocusCommand::Last)
    );
    assert_eq!(
        right_panel_segment_key_action("return"),
        RightPanelSegmentKeyAction::Activate
    );
    assert_eq!(
        right_panel_segment_key_action("escape"),
        RightPanelSegmentKeyAction::Ignore
    );
}

#[test]
fn destructive_confirmations_default_safe_and_own_every_key() {
    assert_eq!(ConfirmationButton::default(), ConfirmationButton::Cancel);
    assert_eq!(
        confirmation_key_action("escape"),
        ConfirmationKeyAction::Dismiss
    );
    assert_eq!(
        confirmation_key_action("tab"),
        ConfirmationKeyAction::ToggleFocus
    );
    assert_eq!(
        confirmation_key_action("arrowleft"),
        ConfirmationKeyAction::Focus(ConfirmationButton::Cancel)
    );
    assert_eq!(
        confirmation_key_action("arrowright"),
        ConfirmationKeyAction::Focus(ConfirmationButton::Confirm)
    );
    assert_eq!(
        confirmation_key_action("return"),
        ConfirmationKeyAction::Activate
    );
    assert_eq!(
        confirmation_key_action("z"),
        ConfirmationKeyAction::Consume,
        "background editor shortcuts must not escape the modal"
    );
}

#[test]
fn task_title_uses_first_nonempty_user_line_and_caps_at_eighty_utf16_units() {
    assert_eq!(
        infer_task_title("\n  fix the release flow  \nmore", chrono::Utc::now()),
        "fix the release flow"
    );
    assert_eq!(
        infer_task_title(&"a".repeat(90), chrono::Utc::now()),
        "a".repeat(80)
    );
    let title = infer_task_title(&"🤖".repeat(50), chrono::Utc::now());
    assert_eq!(title, "🤖".repeat(40));
    assert_eq!(title.encode_utf16().count(), 80);
}

#[test]
fn pending_task_title_collapses_whitespace_and_uses_the_original_ellipsis_cap() {
    assert_eq!(
        derive_pending_task_title("\n  First   line\ttitle  \nSecond line"),
        "First line title"
    );
    let title = derive_pending_task_title(&"a".repeat(90));
    assert_eq!(title, format!("{}...", "a".repeat(77)));
    assert_eq!(title.encode_utf16().count(), 80);
}

#[test]
fn archive_press_reaches_the_original_point_nine_seven_scale() {
    assert_eq!(archive_press_scale(1.0, 0.97, 0.0), 1.0);
    assert!((archive_press_scale(1.0, 0.97, 0.5) - 0.985).abs() < f32::EPSILON);
    assert_eq!(archive_press_scale(1.0, 0.97, 1.0), 0.97);
    assert_eq!(archive_press_scale(0.97, 1.0, 1.0), 1.0);
}

#[test]
fn workspace_leader_opens_session_only_for_g_s_within_timeout() {
    let now = ui_core::host::Tick(5_000_000);
    let mut deadline = None;
    assert!(!match_workspace_leader(
        &mut deadline,
        "g",
        false,
        false,
        now
    ));
    assert!(deadline.is_some());
    assert!(match_workspace_leader(
        &mut deadline,
        "s",
        false,
        false,
        now.saturating_add(Duration::from_millis(1499))
    ));
    assert_eq!(deadline, None);

    assert!(!match_workspace_leader(
        &mut deadline,
        "g",
        false,
        false,
        now
    ));
    assert!(!match_workspace_leader(
        &mut deadline,
        "s",
        false,
        false,
        now.saturating_add(Duration::from_millis(1501))
    ));
    assert!(!match_workspace_leader(
        &mut deadline,
        "g",
        false,
        true,
        now
    ));
    assert_eq!(deadline, None);
}

#[test]
fn global_workspace_shortcuts_match_the_original_modifier_contract() {
    assert_eq!(
        match_global_workspace_shortcut("K", true, false, false),
        Some(GlobalWorkspaceShortcut::Palette)
    );
    assert_eq!(
        match_global_workspace_shortcut("p", true, false, false),
        Some(GlobalWorkspaceShortcut::Palette)
    );
    assert_eq!(
        match_global_workspace_shortcut("n", true, false, false),
        Some(GlobalWorkspaceShortcut::NewChat)
    );
    assert_eq!(
        match_global_workspace_shortcut("F", true, true, false),
        Some(GlobalWorkspaceShortcut::FileSearch)
    );
    assert_eq!(
        match_global_workspace_shortcut("w", true, false, false),
        Some(GlobalWorkspaceShortcut::CloseTab)
    );
    assert_eq!(
        match_global_workspace_shortcut("k", true, true, false),
        None
    );
    assert_eq!(
        match_global_workspace_shortcut("n", true, false, true),
        None
    );
    assert_eq!(
        match_global_workspace_shortcut("f", true, false, false),
        None
    );
}

#[test]
fn browser_addresses_normalize_urls_and_search_queries() {
    for (name, input, expected) in [
        ("empty", "", "about:blank"),
        ("whitespace", "  ", "about:blank"),
        (
            "custom scheme",
            "custom+safe://host/path",
            "custom+safe://host/path",
        ),
        ("blank page", "about:blank", "about:blank"),
        ("host", "example.com", "https://example.com"),
        (
            "host and path",
            "docs.example.com/guide",
            "https://docs.example.com/guide",
        ),
        (
            "query",
            "chro native browser",
            "https://www.google.com/search?q=chro%20native%20browser",
        ),
        (
            "unicode",
            "日本語",
            "https://www.google.com/search?q=%E6%97%A5%E6%9C%AC%E8%AA%9E",
        ),
        (
            "unicode and space",
            "日本語 docs",
            "https://www.google.com/search?q=%E6%97%A5%E6%9C%AC%E8%AA%9E%20docs",
        ),
        (
            "punctuation",
            "what! (now)",
            "https://www.google.com/search?q=what!%20(now)",
        ),
    ] {
        assert_eq!(normalize_browser_url(input), expected, "case {name}");
    }
}

#[test]
fn skills_panel_filters_name_description_path_scope_and_provider() {
    let workspace = backend_protocol::SkillSummary {
        id: "workspace:release".into(),
        name: "Release".into(),
        description: "Ship the desktop app".into(),
        source: backend_protocol::SkillSource::WorkspaceAgents,
        source_label: ".agents".into(),
        source_path: ".agents/skills/release/SKILL.md".into(),
        base_dir: "/repo/.agents/skills".into(),
        abs_dir: "/repo/.agents/skills/release".into(),
    };
    assert!(skill_matches_panel_filters(
        &workspace,
        SkillsScopeFilter::Workspace,
        SkillsProviderFilter::Agents,
        "desktop",
    ));
    assert!(skill_matches_panel_filters(
        &workspace,
        SkillsScopeFilter::All,
        SkillsProviderFilter::All,
        "skill.md",
    ));
    assert!(!skill_matches_panel_filters(
        &workspace,
        SkillsScopeFilter::User,
        SkillsProviderFilter::All,
        "",
    ));
    assert!(!skill_matches_panel_filters(
        &workspace,
        SkillsScopeFilter::All,
        SkillsProviderFilter::Claude,
        "release",
    ));
}

#[test]
fn workspace_skill_paths_are_boundary_safe_and_hidden_aware() {
    assert_eq!(
        skill_tree_path("/repo/skills/release", Some("/repo/")),
        Some("/skills/release".into())
    );
    assert_eq!(
        skill_tree_path("C:\\repo\\.agents\\skills\\release", Some("C:\\repo")),
        Some("/.agents/skills/release".into())
    );
    assert_eq!(skill_tree_path("/repository/skills/x", Some("/repo")), None);
    assert!(tree_path_contains_hidden("/.agents/skills/release"));
    assert!(!tree_path_contains_hidden("/skills/release"));
}

#[test]
fn composer_triggers_match_the_original_suffix_rules_and_precedence() {
    assert_eq!(
        composer_trigger("review @src/ma"),
        Some((ComposerSuggestionKind::At, "src/ma".into()))
    );
    assert_eq!(
        composer_trigger("/review"),
        Some((ComposerSuggestionKind::Skill, "review".into()))
    );
    assert_eq!(composer_trigger("prefix /review"), None);
    assert_eq!(composer_trigger("@src main"), None);
    assert_eq!(
        composer_trigger("/@skill"),
        Some((ComposerSuggestionKind::At, "skill".into()))
    );
}

#[test]
fn composer_triggers_and_replacement_follow_the_caret_in_mid_prompt() {
    let text = "before @src after";
    assert_eq!(
        composer_trigger_at(text, 11),
        Some((ComposerSuggestionKind::At, "src".into(), 7..11))
    );
    assert_eq!(
        replace_composer_trigger_range(text, 7..11),
        ("before   after".into(), 8)
    );

    let text = "top\n/review\nbottom";
    assert_eq!(
        composer_trigger_at(text, 11),
        Some((ComposerSuggestionKind::Skill, "review".into(), 4..11))
    );
    assert_eq!(
        replace_composer_trigger_range(text, 4..11),
        ("top\n \nbottom".into(), 5)
    );
    assert_eq!(composer_trigger_at("日本語 @資料 tail", 1), None);
}

#[test]
fn selected_attachment_replaces_only_the_active_trigger_and_adds_space() {
    assert_eq!(
        remove_composer_trigger("Review @src/ma", ComposerSuggestionKind::At),
        "Review  "
    );
    assert_eq!(
        remove_composer_trigger("before\n/review", ComposerSuggestionKind::Skill),
        "before\n "
    );
    assert_eq!(
        insert_composer_atom_space("beforeafter", 6),
        ("before after".into(), 7, 6)
    );
    assert_eq!(
        insert_composer_atom_space("A🤖B", 2),
        ("A🤖B".into(), "A🤖B".len(), "A🤖B".len())
    );
}

#[test]
fn composer_file_rows_split_muted_directory_from_visible_name_like_the_original() {
    assert_eq!(
        split_composer_file_path("src/components/panel.rs"),
        ("src/components/".into(), "panel.rs".into())
    );
    assert_eq!(
        split_composer_file_path("README.md"),
        (String::new(), "README.md".into())
    );
    assert_eq!(
        split_composer_file_path("src/"),
        ("src/".into(), String::new())
    );
}

#[test]
fn composer_popover_request_states_match_slash_and_at_variants() {
    assert_eq!(
        composer_popover_empty_message(
            ComposerSuggestionKind::Skill,
            ComposerPopoverView::Skills,
            true,
            None,
            "",
            Locale::En,
        ),
        "Loading skills..."
    );
    assert_eq!(
        composer_popover_empty_message(
            ComposerSuggestionKind::Skill,
            ComposerPopoverView::Skills,
            false,
            Some("offline"),
            "review",
            Locale::En,
        ),
        "offline"
    );
    assert_eq!(
        composer_popover_empty_message(
            ComposerSuggestionKind::At,
            ComposerPopoverView::Files,
            true,
            Some("offline"),
            "",
            Locale::En,
        ),
        "Type to search files",
        "the original @ popover keeps transport state silent"
    );
    assert_eq!(
        composer_popover_empty_message(
            ComposerSuggestionKind::At,
            ComposerPopoverView::Categories,
            true,
            Some("offline"),
            "needle",
            Locale::En,
        ),
        "No results found"
    );
}

#[test]
fn native_image_picker_accepts_only_image_mime_extensions() {
    assert_eq!(image_mime_type(Path::new("photo.JPEG")), Some("image/jpeg"));
    assert_eq!(
        image_mime_type(Path::new("diagram.svg")),
        Some("image/svg+xml")
    );
    assert_eq!(image_mime_type(Path::new("notes.md")), None);
    assert_eq!(image_mime_type(Path::new("README")), None);
}

#[test]
fn execution_options_capture_exact_submit_time_fields() {
    let state = ExecutionOptionsState {
        project_id: None,
        project_path: Some("/repo".into()),
        generation: 3,
        use_worktree: false,
        is_repository: true,
        base_branch: Some("release/next".into()),
        branches: Vec::new(),
        branch_query: String::new(),
        loading: false,
        error: None,
    };
    assert_eq!(
        state.submission_payload(),
        (Some(false), Some("release/next".into()))
    );
}

#[test]
fn composer_message_mode_matches_selected_run_and_retry_contract() {
    assert_eq!(
        super::composer_task_message_mode(
            Some(backend_protocol::RunId::from_uuid(Uuid::from_u128(7),)),
            false
        ),
        backend_protocol::TaskMessageMode::Auto
    );
    assert_eq!(
        super::composer_task_message_mode(None, false),
        backend_protocol::TaskMessageMode::New
    );
    // Explicit retry bypasses this helper and is constructed with Auto in
    // retry_conversation_turn, matching use-single-session-controller.
}

#[test]
fn prompt_queue_send_now_pops_immediately_and_only_restores_after_a_block() {
    assert_eq!(send_now_start(false), SendNowStart::DispatchImmediately);
    assert_eq!(send_now_start(true), SendNowStart::CancelAndPoll);
    assert_eq!(send_now_poll(true, true, false), SendNowPoll::Wait);
    assert_eq!(send_now_poll(true, false, true), SendNowPoll::Dispatch);
    assert_eq!(send_now_poll(true, true, true), SendNowPoll::RestoreBlocked);
    assert_eq!(
        send_now_poll(false, false, false),
        SendNowPoll::RestoreBlocked
    );
    assert!(prompt_queue_may_auto_dispatch(false, false, false, false));
    assert!(!prompt_queue_may_auto_dispatch(false, true, false, false));
    assert!(!prompt_queue_may_auto_dispatch(false, false, true, false));
    assert!(!prompt_queue_may_auto_dispatch(true, false, false, false));
}

#[test]
fn promoted_local_prompt_hands_off_to_server_queue_during_the_first_turn() {
    assert!(!prompt_queue_may_auto_dispatch(false, false, true, false));
    assert!(prompt_queue_may_auto_dispatch(false, false, true, true));
    assert!(prompt_queue_may_auto_dispatch(false, false, false, true));
    assert!(!prompt_queue_may_auto_dispatch(true, false, true, true));
    assert!(!prompt_queue_may_auto_dispatch(false, true, true, true));
}

#[test]
fn promoted_task_overlay_survives_until_authoritative_raw_task_arrives() {
    let task_id = backend_protocol::TaskId::from_uuid(Uuid::from_u128(7));
    let project_id = backend_protocol::ProjectId::from_uuid(Uuid::from_u128(11));
    let timestamp = Utc.with_ymd_and_hms(2026, 8, 1, 0, 0, 0).unwrap();
    let optimistic = backend_protocol::Task {
        title_pinned: false,
        id: task_id,
        slug: None,
        project_id,
        parent_task_id: None,
        title: "Temporary title".into(),
        description: None,
        status: backend_protocol::TaskStatus::Pending,
        due_at: None,
        branch: None,
        worktree_path: None,
        home_dir: None,
        icon: None,
        archived_at: None,
        worktree_deleted: false,
        active_session_id: None,
        awaiting_input: false,
        created_at: timestamp,
        updated_at: timestamp,
        sort_order: 0,
        last_executor: None,
        last_summary: None,
        forked_from_title: None,
        delegated_from_title: None,
        delegated_from_id: None,
        note: None,
        merge_state: None,
        archive_reason: None,
    };
    let promoted = HashMap::from([(task_id, optimistic.clone())]);

    let displayed = tasks_with_ui_overlays(&[], &promoted, &HashMap::new(), &HashMap::new());
    assert_eq!(displayed, vec![optimistic.clone()]);

    let mut authoritative = optimistic;
    authoritative.title = "Authoritative title".into();
    authoritative.status = backend_protocol::TaskStatus::Completed;
    let displayed = tasks_with_ui_overlays(
        std::slice::from_ref(&authoritative),
        &promoted,
        &HashMap::new(),
        &HashMap::new(),
    );
    assert_eq!(displayed, vec![authoritative]);
}

#[gpui::test]
fn closing_a_tab_mid_run_drops_its_optimistic_running_row(cx: &mut gpui::TestAppContext) {
    let tab_id = TabId(Uuid::from_u128(53));
    let project_id = backend_protocol::ProjectId::from_uuid(Uuid::from_u128(59));
    let timestamp = Utc.with_ymd_and_hms(2026, 8, 1, 0, 0, 0).unwrap();
    let mut settled = optimistic_new_task_row(tab_id, project_id, "Prompt".into(), timestamp);
    settled.id = backend_protocol::TaskId::from_uuid(Uuid::from_u128(61));
    settled.title = "Server title".into();
    settled.status = backend_protocol::TaskStatus::Completed;

    let mut state = state_with_send(
        cx,
        tab_id,
        Some(settled.id),
        PendingPromptPhase::Running {
            run_id: backend_protocol::RunId::from_uuid(Uuid::from_u128(67)),
        },
        PendingTaskOverlay {
            task: optimistic_new_task_row(tab_id, project_id, "Prompt".into(), timestamp),
            target: None,
            submitted_at: timestamp,
        },
    );
    state.set_backend_tasks(vec![settled.clone()]);

    assert_eq!(state.activity(&settled), SessionActivity::Running);

    state.retain_send_tabs(&HashSet::new());

    assert!(state.read(|store| store.local().pending_prompts.is_empty()));
    assert!(
        state.read(|store| store.local().pending_task_rows.is_empty()),
        "a closed tab keeps no optimistic row; nothing is left to reconcile it away"
    );
    assert_eq!(
        state.activity(&settled),
        SessionActivity::Idle(SessionOutcome::Completed),
        "the finished session must stop showing as running"
    );
}

#[test]
fn merge_availability_uses_net_changes_and_keeps_unknown_servers_compatible() {
    use super::right_dock::{merge_has_work, merge_hint};

    assert!(merge_has_work(2, Some(true)));
    assert!(!merge_has_work(2, Some(false)));
    assert!(merge_has_work(1, None));
    for judgment in [None, Some(false), Some(true)] {
        assert!(!merge_has_work(0, judgment));
    }
    assert_eq!(
        merge_hint(false, Some("main"), 0, None, 1),
        "No commits to merge yet"
    );
    assert_eq!(
        merge_hint(false, Some("main"), 1, None, 2),
        "Replay this branch on top of main, then merge it"
    );
}

#[test]
fn integration_hints_say_why_a_button_is_inert_and_what_a_merge_will_do() {
    use super::right_dock::{merge_hint, rebase_hint};

    assert_eq!(
        merge_hint(false, Some("main"), 1, Some(true), 3),
        "Replay this branch on top of main, then merge it"
    );
    assert_eq!(
        merge_hint(false, Some("main"), 2, Some(true), 0),
        "Merge this branch into main"
    );
    assert_eq!(
        merge_hint(false, Some("main"), 2, Some(false), 3),
        "These commits add no changes to main"
    );
    assert_eq!(
        merge_hint(false, None, 1, Some(true), 0),
        "Waiting for the run's target branch"
    );
    assert_eq!(
        merge_hint(true, Some("main"), 1, Some(true), 0),
        "Resolve the in-progress rebase first"
    );

    assert_eq!(
        rebase_hint(false, Some("main"), 3),
        "Replay this branch on top of main"
    );
    assert_eq!(
        rebase_hint(false, Some("main"), 0),
        "Already up to date with main"
    );
    assert_eq!(
        rebase_hint(false, None, 3),
        "Waiting for the run's target branch"
    );
    assert_eq!(
        rebase_hint(true, Some("main"), 3),
        "Resolve the in-progress rebase first"
    );
}

#[gpui::test]
fn a_session_the_backend_settled_stops_showing_as_running_without_its_tab_reconciling(
    cx: &mut gpui::TestAppContext,
) {
    // A follow-up was accepted, then nothing reconciled the tab (its run
    // stream is not loaded). Once the task row shows no run active and was
    // updated after the send, the send no longer keeps the session running.
    let tab_id = TabId(Uuid::from_u128(71));
    let project_id = backend_protocol::ProjectId::from_uuid(Uuid::from_u128(73));
    let sent_at = Utc.with_ymd_and_hms(2026, 8, 1, 0, 0, 0).unwrap();
    let mut task = optimistic_new_task_row(tab_id, project_id, "Session".into(), sent_at);
    task.id = backend_protocol::TaskId::from_uuid(Uuid::from_u128(79));
    task.created_at -= chrono::Duration::hours(1);
    let mut state = state_with_send(
        cx,
        tab_id,
        Some(task.id),
        PendingPromptPhase::Running {
            run_id: backend_protocol::RunId::from_uuid(Uuid::from_u128(83)),
        },
        PendingTaskOverlay {
            task: task.clone(),
            target: Some(task.id),
            submitted_at: sent_at,
        },
    );
    let mut running = task.clone();
    running.status = backend_protocol::TaskStatus::InProgress;
    running.updated_at = sent_at + chrono::Duration::milliseconds(100);
    state.set_backend_tasks(vec![running.clone()]);
    assert_eq!(state.activity(&running), SessionActivity::Running);

    let mut settled = task.clone();
    settled.status = backend_protocol::TaskStatus::Completed;
    settled.updated_at = sent_at + chrono::Duration::milliseconds(300);
    state.set_backend_tasks(vec![settled.clone()]);
    assert_eq!(state.display_tasks().tasks.as_ref(), &vec![settled.clone()]);
    assert_eq!(
        state.activity(&settled),
        SessionActivity::Idle(SessionOutcome::Completed)
    );
}

/// A session store in a test app, edited the way the window edits it.
struct TestSessions<'a> {
    store: gpui::Entity<crate::shell::session::SessionStore>,
    cx: &'a mut gpui::TestAppContext,
}

impl TestSessions<'_> {
    fn set_backend_tasks(&mut self, tasks: Vec<backend_protocol::Task>) {
        self.store.update(self.cx, |store, cx| {
            store.list_tasks(tasks, cx);
        });
    }

    fn send(&mut self, tab_id: TabId, pending: PendingPromptState, overlay: PendingTaskOverlay) {
        self.store.update(self.cx, |store, cx| {
            store.write_local(cx, |local| {
                local.pending_prompts.insert(tab_id, pending);
                local.pending_task_rows.insert(tab_id, overlay);
            })
        });
    }

    fn retain_send_tabs(&mut self, live: &HashSet<TabId>) {
        self.store
            .update(self.cx, |store, cx| store.retain_send_tabs(live, cx));
    }

    fn read<R>(&mut self, read: impl FnOnce(&crate::shell::session::SessionStore) -> R) -> R {
        self.store.read_with(self.cx, |store, _| read(store))
    }

    fn activity(&mut self, task: &backend_protocol::Task) -> SessionActivity {
        self.read(|store| store.activity(task))
    }

    fn display_tasks(&mut self) -> crate::shell::session::TaskList {
        self.read(|store| store.display_tasks())
    }
}

/// A session store holding one tab's send and its row.
fn state_with_send(
    cx: &mut gpui::TestAppContext,
    tab_id: TabId,
    task_id: Option<backend_protocol::TaskId>,
    phase: PendingPromptPhase,
    overlay: PendingTaskOverlay,
) -> TestSessions<'_> {
    let store = cx
        .update(|cx| gpui::AppContext::new(cx, |_| crate::shell::session::SessionStore::default()));
    let mut state = TestSessions { store, cx };
    state.send(
        tab_id,
        PendingPromptState {
            task_id,
            phase,
            restoration: None,
            retry_queue_item: None,
        },
        overlay,
    );
    state
}

#[gpui::test]
fn an_unaccepted_submission_keeps_its_row_running_through_unrelated_updates(
    cx: &mut gpui::TestAppContext,
) {
    // Before the backend accepts the run, an update to the task row (a rename,
    // say) says nothing about the send, so the session stays running.
    let tab_id = TabId(Uuid::from_u128(89));
    let project_id = backend_protocol::ProjectId::from_uuid(Uuid::from_u128(97));
    let sent_at = Utc.with_ymd_and_hms(2026, 8, 1, 0, 0, 0).unwrap();
    let mut task = optimistic_new_task_row(tab_id, project_id, "Session".into(), sent_at);
    task.id = backend_protocol::TaskId::from_uuid(Uuid::from_u128(101));
    let mut state = state_with_send(
        cx,
        tab_id,
        Some(task.id),
        PendingPromptPhase::Creating,
        PendingTaskOverlay {
            task: task.clone(),
            target: Some(task.id),
            submitted_at: sent_at,
        },
    );
    let mut renamed = task.clone();
    renamed.title = "Renamed".into();
    renamed.status = backend_protocol::TaskStatus::Completed;
    renamed.updated_at = sent_at + chrono::Duration::seconds(1);
    state.set_backend_tasks(vec![renamed.clone()]);

    assert_eq!(state.activity(&renamed), SessionActivity::Running);
}

#[gpui::test]
fn new_task_row_is_visible_before_create_response_without_entering_raw_truth(
    cx: &mut gpui::TestAppContext,
) {
    let tab_id = TabId(Uuid::from_u128(19));
    let project_id = backend_protocol::ProjectId::from_uuid(Uuid::from_u128(23));
    let timestamp = Utc.with_ymd_and_hms(2026, 8, 1, 0, 0, 0).unwrap();
    let pending = optimistic_new_task_row(tab_id, project_id, "New task prompt".into(), timestamp);
    let mut state = state_with_send(
        cx,
        tab_id,
        None,
        PendingPromptPhase::Creating,
        PendingTaskOverlay {
            task: pending.clone(),
            target: None,
            submitted_at: timestamp,
        },
    );

    let displayed = state.display_tasks();
    assert_eq!(displayed.tasks.as_ref(), &vec![pending.clone()]);
    assert!(
        state.read(|store| store.backend_tasks().is_empty()),
        "UI projection must not mutate raw task truth"
    );
    assert_eq!(
        pending.active_session_id, None,
        "rows carry no made-up session"
    );
    assert_eq!(state.activity(&pending), SessionActivity::Running);
}

#[gpui::test]
fn an_accepted_new_session_keeps_its_provisional_row_running_until_the_feed_carries_it(
    cx: &mut gpui::TestAppContext,
) {
    // The create result named the task, but the task feed has not delivered
    // it yet: the provisional row stays listed, and the send still runs it.
    let tab_id = TabId(Uuid::from_u128(37));
    let project_id = backend_protocol::ProjectId::from_uuid(Uuid::from_u128(41));
    let timestamp = Utc.with_ymd_and_hms(2026, 8, 1, 0, 0, 0).unwrap();
    let provisional = optimistic_new_task_row(tab_id, project_id, "Prompt".into(), timestamp);
    let created = backend_protocol::TaskId::from_uuid(Uuid::from_u128(43));
    let mut state = state_with_send(
        cx,
        tab_id,
        Some(created),
        PendingPromptPhase::Running {
            run_id: backend_protocol::RunId::from_uuid(Uuid::from_u128(47)),
        },
        PendingTaskOverlay {
            task: provisional.clone(),
            target: Some(created),
            submitted_at: timestamp,
        },
    );

    assert_eq!(
        state.display_tasks().tasks.as_ref(),
        &vec![provisional.clone()]
    );
    assert_eq!(state.activity(&provisional), SessionActivity::Running);
}

#[gpui::test]
fn an_unaccepted_new_session_never_claims_another_row_in_its_project(
    cx: &mut gpui::TestAppContext,
) {
    // Two sends start new sessions in one project. Before either create
    // result names its task, the backend streams a task created in that
    // project: it may be either send's, or another client's. No pending row
    // may take it over; each stays a provisional row of its own.
    let first_tab = TabId(Uuid::from_u128(29));
    let second_tab = TabId(Uuid::from_u128(30));
    let project_id = backend_protocol::ProjectId::from_uuid(Uuid::from_u128(31));
    let sent_at = Utc.with_ymd_and_hms(2026, 8, 1, 0, 0, 0).unwrap();
    let first = optimistic_new_task_row(first_tab, project_id, "First".into(), sent_at);
    let second = optimistic_new_task_row(second_tab, project_id, "Second".into(), sent_at);
    let mut streamed = first.clone();
    streamed.id = backend_protocol::TaskId::from_uuid(Uuid::from_u128(43));
    streamed.title = "Server title".into();
    streamed.created_at += chrono::Duration::seconds(1);
    streamed.updated_at = streamed.created_at;
    let overlay = |task: &backend_protocol::Task| PendingTaskOverlay {
        task: task.clone(),
        target: None,
        submitted_at: sent_at,
    };
    let pending_rows =
        HashMap::from([(first_tab, overlay(&first)), (second_tab, overlay(&second))]);

    let displayed = tasks_with_ui_overlays(
        std::slice::from_ref(&streamed),
        &HashMap::new(),
        &pending_rows,
        &HashMap::new(),
    );

    let row = |id| displayed.iter().find(|task| task.id == id);
    assert_eq!(displayed.len(), 3, "{displayed:?}");
    assert_eq!(row(streamed.id).unwrap().title, "Server title");
    assert_eq!(row(first.id), Some(&first));
    assert_eq!(row(second.id), Some(&second));

    let mut state = state_with_send(
        cx,
        first_tab,
        None,
        PendingPromptPhase::Creating,
        overlay(&first),
    );
    state.send(
        second_tab,
        PendingPromptState {
            task_id: None,
            phase: PendingPromptPhase::Creating,
            restoration: None,
            retry_queue_item: None,
        },
        overlay(&second),
    );
    state.set_backend_tasks(vec![streamed.clone()]);
    assert_eq!(
        state.activity(&streamed),
        SessionActivity::Idle(SessionOutcome::New),
        "neither send runs the streamed task"
    );
    assert_eq!(state.activity(&first), SessionActivity::Running);
    assert_eq!(state.activity(&second), SessionActivity::Running);
}

#[test]
fn follow_up_overlay_keeps_the_streamed_task_fields_it_does_not_own() {
    let tab_id = TabId(Uuid::from_u128(53));
    let project_id = backend_protocol::ProjectId::from_uuid(Uuid::from_u128(59));
    let created_at = Utc.with_ymd_and_hms(2026, 8, 1, 0, 0, 0).unwrap();
    let sent_at = created_at + chrono::Duration::hours(1);
    let mut delegated = optimistic_new_task_row(tab_id, project_id, "Delegated".into(), created_at);
    delegated.id = backend_protocol::TaskId::from_uuid(Uuid::from_u128(61));
    delegated.delegated_from_title = Some("Parent".into());
    delegated.forked_from_title = Some("Origin".into());
    delegated.worktree_deleted = true;
    delegated.last_summary = Some("Done".into());
    let mut follow_up = optimistic_new_task_row(tab_id, project_id, "Follow up".into(), sent_at);
    follow_up.id = delegated.id;
    let pending_rows = HashMap::from([(
        tab_id,
        PendingTaskOverlay {
            task: follow_up,
            target: Some(delegated.id),
            submitted_at: sent_at,
        },
    )]);

    let [overlaid] = tasks_with_ui_overlays(
        std::slice::from_ref(&delegated),
        &HashMap::new(),
        &pending_rows,
        &HashMap::new(),
    )
    .try_into()
    .unwrap();

    assert_eq!(overlaid.delegated_from_title.as_deref(), Some("Parent"));
    assert_eq!(overlaid.forked_from_title.as_deref(), Some("Origin"));
    assert!(overlaid.worktree_deleted);
    assert_eq!(overlaid.last_summary.as_deref(), Some("Done"));
    assert_eq!(overlaid.title, "Delegated");
    assert_eq!(overlaid.active_session_id, delegated.active_session_id);
    assert_eq!(overlaid.updated_at, sent_at);
}

#[test]
fn acknowledged_title_override_wins_without_mutating_raw_stream_truth() {
    let task_id = backend_protocol::TaskId::from_uuid(Uuid::from_u128(13));
    let timestamp = Utc.with_ymd_and_hms(2026, 8, 1, 0, 0, 0).unwrap();
    let raw = backend_protocol::Task {
        title_pinned: false,
        id: task_id,
        slug: None,
        project_id: backend_protocol::ProjectId::from_uuid(Uuid::from_u128(17)),
        parent_task_id: None,
        title: "Stream title".into(),
        description: None,
        status: backend_protocol::TaskStatus::Pending,
        due_at: None,
        branch: None,
        worktree_path: None,
        home_dir: None,
        icon: None,
        archived_at: None,
        worktree_deleted: false,
        active_session_id: None,
        awaiting_input: false,
        created_at: timestamp,
        updated_at: timestamp,
        sort_order: 0,
        last_executor: None,
        last_summary: None,
        forked_from_title: None,
        delegated_from_title: None,
        delegated_from_id: None,
        note: None,
        merge_state: None,
        archive_reason: None,
    };
    let title_overrides = HashMap::from([(task_id, "Renamed session".into())]);

    let displayed = tasks_with_ui_overlays(
        std::slice::from_ref(&raw),
        &HashMap::new(),
        &HashMap::new(),
        &title_overrides,
    );
    assert_eq!(displayed[0].title, "Renamed session");
    assert_eq!(raw.title, "Stream title");
}

#[test]
fn conversation_find_counts_occurrences_and_navigation_wraps() {
    let rows = vec![
        "Alpha alpha beta".to_string(),
        "nothing".to_string(),
        "ALPHA".to_string(),
    ];
    assert_eq!(conversation_find_matches(&rows, " alpha "), vec![0, 0, 2]);
    assert!(conversation_find_matches(&rows, "   ").is_empty());

    // The first navigation selects the first/last match without skipping
    // it, then subsequent steps wrap exactly like the browser original.
    assert_eq!(next_conversation_find_index(0, 3, false, 1), 0);
    assert_eq!(next_conversation_find_index(0, 3, false, -1), 2);
    assert_eq!(next_conversation_find_index(2, 3, true, 1), 0);
    assert_eq!(next_conversation_find_index(0, 3, true, -1), 2);
    assert_eq!(
        conversation_nav_label(
            "<context>\n<file path=\"src/main.rs\" />\n</context>\n\n  Fix launch\nmore"
        ),
        "Fix launch"
    );
    assert_eq!(
        conversation_nav_label("# Fix the **contact** sync\nbody"),
        "Fix the contact sync"
    );
}

#[test]
fn conversation_list_prepend_preserves_the_history_anchor() {
    let state = ListState::new(500, ListAlignment::Top, px(CONVERSATION_LIST_OVERDRAW));
    state.scroll_to(ListOffset {
        item_ix: 380,
        offset_in_item: px(7.0),
    });

    state.splice(0..0, 120);

    assert_eq!(state.item_count(), 620);
    assert_eq!(state.logical_scroll_top().item_ix, 500);
    assert_eq!(state.logical_scroll_top().offset_in_item, px(7.0));
}

#[test]
fn conversation_anchor_reserves_only_the_unfilled_viewport() {
    assert_eq!(
        conversation_anchor_end_space(px(800.0), Some(px(260.0))),
        px(540.0)
    );
    assert_eq!(
        conversation_anchor_end_space(px(800.0), Some(px(920.0))),
        px(0.0)
    );
}

/// A reserve as tall as the viewport leaves GPUI's list no room for any row,
/// so an unmeasured turn must reserve nothing rather than a guessed viewport.
#[test]
fn conversation_anchor_never_reserves_the_whole_viewport() {
    assert_eq!(conversation_anchor_end_space(px(800.0), None), px(0.0));
    assert!(conversation_anchor_end_space(px(800.0), Some(px(1.0))) < px(800.0));
}

#[test]
fn streamed_markdown_invalidates_only_the_changed_blocks() {
    let run_id = backend_protocol::RunId::from_uuid(Uuid::from_u128(54));
    let entry = |content: &str| {
        std::sync::Arc::new(backend_protocol::DisplayEntry {
            key: "assistant-54".into(),
            run_id,
            source_index: 0,
            kind: backend_protocol::DisplayEntryKind::Normalized(Box::new(
                backend_protocol::NormalizedEntry {
                    timestamp: None,
                    entry_type: backend_protocol::NormalizedEntryType::AssistantMessage,
                    content: content.into(),
                    metadata: None,
                },
            ))
            .into(),
            wire: serde_json::Value::Null.into(),
        })
    };
    let markdown = |hash, content: &str, tail: &str| {
        std::sync::Arc::new(ConversationMarkdownDocument {
            content_hash: hash,
            content: std::sync::Arc::from(content),
            document: parser::parse_vault_document(content),
            blocks: std::sync::Arc::from([
                ConversationMarkdownBlock::Paragraph("stable".into()),
                ConversationMarkdownBlock::Paragraph(tail.into()),
            ]),
        })
    };
    let rows = |content: &str, hash, tail: &str| {
        let entry = entry(content);
        let markdown = markdown(hash, content, tail);
        (0..2)
            .map(|block_index| RichConversationRow {
                group_key: "turn-54".into(),
                kind: RichConversationRowKind::AssistantBlock {
                    entry: entry.clone(),
                    markdown: markdown.clone(),
                    block_index: Some(block_index),
                    actions_owner: true,
                    show_actions: block_index == 1,
                    allow_fork: true,
                    turn_timestamp: None,
                },
                search_text: if block_index == 0 {
                    content.into()
                } else {
                    String::new()
                },
                spacing_after: if block_index == 1 { 8.0 } else { 12.0 },
            })
            .collect::<Vec<_>>()
    };

    let previous = rows("stable\nold", 1, "old");
    let next = rows("stable\nnew", 2, "new");
    assert_eq!(changed_slice_range(&previous, &next), Some(1..2));
}

#[test]
fn pending_prompt_survives_non_user_rows_until_its_user_message_materializes() {
    let run_id = backend_protocol::RunId::from_uuid(Uuid::from_u128(53));
    let assistant = backend_protocol::display_entries_from_log_document(
        run_id,
        &[serde_json::json!({
            "type": "NORMALIZED_ENTRY",
            "content": {"type": {"type": "assistant_message"}, "content": "Working"}
        })],
    );
    assert!(!run_has_user_message(&assistant, run_id));

    let user = backend_protocol::display_entries_from_log_document(
        run_id,
        &[serde_json::json!({
            "type": "NORMALIZED_ENTRY",
            "content": {"type": {"type": "user_message"}, "content": "Prompt"}
        })],
    );
    assert!(run_has_user_message(&user, run_id));
    assert!(!run_has_user_message(
        &user,
        backend_protocol::RunId::from_uuid(Uuid::from_u128(59))
    ));
}

fn visible_history_run_ids(
    runs: &[backend_protocol::Run],
    active_run_id: Option<backend_protocol::RunId>,
    historic_limit: usize,
    loaded: &HashSet<backend_protocol::RunId>,
) -> HashSet<backend_protocol::RunId> {
    let mut visible = loaded.clone();
    if let Some(active_run_id) = active_run_id {
        visible.insert(active_run_id);
    }
    let mut historic = runs
        .iter()
        .filter(|run| Some(run.id) != active_run_id)
        .filter(|run| run.status != backend_protocol::RunStatus::Running)
        .collect::<Vec<_>>();
    historic.sort_by_key(|run| run.created_at);
    visible.extend(
        historic
            .into_iter()
            .rev()
            .take(historic_limit)
            .map(|run| run.id),
    );
    visible
}

/// A run of the task `99`, written at `seconds`.
pub(super) fn run_fixture(
    id: u128,
    status: backend_protocol::RunStatus,
    seconds: i64,
) -> backend_protocol::Run {
    let timestamp = Utc.timestamp_opt(seconds, 0).single().unwrap();
    backend_protocol::Run {
        id: backend_protocol::RunId::from_uuid(Uuid::from_u128(id)),
        slug: None,
        task_id: backend_protocol::TaskId::from_uuid(Uuid::from_u128(99)),
        execution_mode: backend_protocol::ExecutionMode::Local,
        status,
        run_reason: None,
        executor_action: None,
        executor_action_type: None,
        exit_code: None,
        dropped: false,
        before_head_commit: None,
        after_head_commit: None,
        branch_name: None,
        target_branch: None,
        container_ref: None,
        workspace_path: None,
        executor_label: None,
        resume_session_id: None,
        worktree_deleted: false,
        executor_job_id: None,
        s3_prefix: None,
        logs_uri: None,
        summary_uri: None,
        diffs_prefix: None,
        logs_retrieval_failed: false,
        started_at: None,
        completed_at: None,
        created_at: timestamp,
        updated_at: timestamp,
        failure: None,
        stop_requested_at: None,
    }
}

#[test]
fn history_window_keeps_the_active_run_and_three_newest_completed_runs() {
    let run = run_fixture;

    let runs = vec![
        run(1, backend_protocol::RunStatus::Completed, 1),
        run(2, backend_protocol::RunStatus::Completed, 2),
        run(3, backend_protocol::RunStatus::Completed, 3),
        run(4, backend_protocol::RunStatus::Completed, 4),
        run(5, backend_protocol::RunStatus::Running, 5),
    ];
    let active = backend_protocol::RunId::from_uuid(Uuid::from_u128(5));
    let visible = visible_history_run_ids(&runs, Some(active), 3, &HashSet::new());
    let retained = visible_history_run_ids(
        &runs,
        Some(active),
        3,
        &HashSet::from([backend_protocol::RunId::from_uuid(Uuid::from_u128(1))]),
    );
    assert_eq!(
        retained.len(),
        5,
        "new live turns cannot evict already loaded turns"
    );
    assert_eq!(visible.len(), 4);
    assert!(!visible.contains(&backend_protocol::RunId::from_uuid(Uuid::from_u128(1))));
    for id in 2..=5 {
        assert!(visible.contains(&backend_protocol::RunId::from_uuid(Uuid::from_u128(id))));
    }
}

#[test]
fn tool_rows_keep_original_open_actions_and_failure_disclosure_defaults() {
    let file = backend_protocol::ActionType::FileEdit {
        path: "src/main.rs:42:7".into(),
        changes: Vec::new(),
    };
    assert_eq!(
        conversation_tool_link_action(&file),
        Some(ConversationLinkAction::File("src/main.rs:42:7".into()))
    );
    let web = backend_protocol::ActionType::WebFetch {
        url: "https://example.com/docs".into(),
    };
    assert_eq!(
        conversation_tool_link_action(&web),
        Some(ConversationLinkAction::External(
            "https://example.com/docs".into()
        ))
    );
    assert_eq!(
        conversation_tool_link_action(&backend_protocol::ActionType::WebFetch {
            url: "javascript:alert(1)".into(),
        }),
        None
    );

    let command = backend_protocol::ActionType::CommandRun {
        command: "false".into(),
        description: None,
        result: None,
    };
    assert!(tool_should_default_expand(
        &command,
        &backend_protocol::NormalizedToolStatus::Failed
    ));
    assert!(!tool_should_default_expand(
        &file,
        &backend_protocol::NormalizedToolStatus::Failed
    ));
    assert_eq!(
        tool_status_detail(
            &backend_protocol::NormalizedToolStatus::Denied {
                reason: Some("Not approved".into())
            },
            Locale::En
        ),
        Some("Denial Reason: Not approved".into())
    );
}

#[test]
fn conversation_markdown_links_preserve_safe_external_and_internal_actions() {
    let content = "[web](https://example.com/a) [file](src/main.rs:12:3) [folder](/Users/alice/My%20Folder) [[notes/plan#Scope|Plan]] [bad](javascript:alert(1)) `README.md:4`";
    let document = parser::parse_vault_document(content);
    let actions = conversation_links(&document, content)
        .into_iter()
        .map(|link| link.action)
        .collect::<Vec<_>>();
    assert_eq!(
        actions,
        vec![
            ConversationLinkAction::External("https://example.com/a".into()),
            ConversationLinkAction::File("src/main.rs:12:3".into()),
            ConversationLinkAction::File("/Users/alice/My Folder".into()),
            ConversationLinkAction::File("notes/plan".into()),
            ConversationLinkAction::File("README.md:4".into()),
        ]
    );
    assert_eq!(
        safe_external_url(" mailto:user@example.com "),
        Some("mailto:user@example.com".into())
    );
    assert_eq!(safe_external_url("javascript:alert(1)"), None);
    assert_eq!(
        safe_external_url("chro-ai.com/docs"),
        Some("https://chro-ai.com/docs".into())
    );
    for file in ["README.md", "main.rs", "build.sh", "archive.zip"] {
        assert_eq!(safe_external_url(file), None, "{file} is a file, not a URL");
    }
    assert!(!looks_like_conversation_file_path("javascript:alert(1)"));
    assert!(looks_like_conversation_file_path("C:\\repo\\main.rs"));
    assert_eq!(
        strip_file_line_column_suffix("C:\\repo\\main.rs:12:3"),
        "C:\\repo\\main.rs"
    );
    assert_eq!(
        normalize_conversation_file_path_href(" /Users/alice/My%20Folder "),
        "/Users/alice/My Folder"
    );
    assert_eq!(
        normalize_conversation_file_path_href("broken%FFpath.md"),
        "broken%FFpath.md"
    );
}

#[test]
fn conversation_file_urls_work_in_both_markdown_projections() {
    let source = concat!(
        "- **全体運用SVG表** : [operations-dashboard.svg](file:///Users/me/My%20Files/operations-dashboard.svg)",
        "（再集計スクリプト : [build_dashboard.py](file:///Users/me/build_dashboard.py)） ",
        "[approvals.rs](file:///src/approvals.rs#L280-L281) ",
        "[main.rs](file://localhost/Users/me/main.rs#L10C2-L20C4) ",
        "[win](file:///C:/repo/main.rs#L12) [a.rs](src/a.rs#L10-L20) ",
        "`file:///tmp/board.svg`",
    );
    let pieces = conversation_inline_pieces(source);
    let ConversationInlinePiece::Text(text) = &pieces[0] else {
        panic!("expected list text")
    };
    let expected = [
        (
            "operations-dashboard.svg",
            "/Users/me/My Files/operations-dashboard.svg",
        ),
        ("build_dashboard.py", "/Users/me/build_dashboard.py"),
        ("approvals.rs", "/src/approvals.rs:280"),
        ("main.rs", "/Users/me/main.rs:10:2"),
        ("win", "C:/repo/main.rs:12"),
        ("a.rs", "src/a.rs:10"),
        ("file:///tmp/board.svg", "/tmp/board.svg"),
    ];
    let links = conversation_links(&parser::parse_vault_document(source), source);
    for (plain, links) in [(&text.text[..], &text.links), (source, &links)] {
        assert_eq!(links.len(), expected.len(), "{links:?}");
        for (link, (label, path)) in links.iter().zip(expected) {
            assert_eq!(&plain[link.hit_range.clone()], label);
            assert_eq!(link.action, ConversationLinkAction::File(path.into()));
        }
    }
    let image = conversation_inline_pieces("![alt](file:///My%20Files/board.svg)");
    let ConversationInlinePiece::Image { url, .. } = &image[0] else {
        panic!("expected image")
    };
    assert_eq!(
        normalize_conversation_file_path_href(url),
        "/My Files/board.svg"
    );
}

#[test]
fn conversation_file_urls_refuse_remote_authorities_and_other_schemes() {
    for href in [
        "file://remote-host/share/file.svg",
        "file://localhost@remote/share/file.svg",
        "file:////host/file.svg",
        "file:///%2Fhost/file.svg",
        "file:///%5Chost/file.svg",
        "javascript:alert(1)",
        "javascript:dir/file.svg#L12",
        "javascript:123",
        "data:42",
        "data:text/plain,file.svg",
        "ftp://host/file.svg",
        "other:dir/file.svg:12",
    ] {
        assert!(!looks_like_conversation_file_path(href), "{href}");
        let source = format!("[file.svg]({href}) `{href}`");
        let pieces = conversation_inline_pieces(&source);
        let ConversationInlinePiece::Text(text) = &pieces[0] else {
            panic!("expected text")
        };
        assert!(text.links.is_empty(), "{href}: {:?}", text.links);
    }
}

/// A list item is painted as a marker cell plus the same inline element a
/// paragraph gets, so the item's prose has to survive the inline pipeline with
/// its marker (and any task box) dropped. This lets both shape at the
/// transcript's body size instead of the editor's.
#[test]
fn extensionless_file_candidates_keep_code_style_until_the_scoped_probe_resolves() {
    let pieces = conversation_inline_pieces("`Makefile`");
    let ConversationInlinePiece::Text(text) = &pieces[0] else {
        panic!("expected inline text")
    };
    assert_eq!(text.runs[0].style, ConversationInlineStyle::Code);
    assert!(text
        .links
        .iter()
        .any(|link| matches!(&link.action,ConversationLinkAction::File(path) if path=="Makefile")));
}

#[test]
fn list_item_prose_drops_its_marker_and_keeps_inline_styles() {
    let prose = |source: &str| match &conversation_inline_pieces(source)[0] {
        ConversationInlinePiece::Text(text) => text.clone(),
        piece => panic!("expected list prose, got {piece:?}"),
    };

    let bullet = prose("- `main` を確認");
    assert_eq!(bullet.text, "main を確認");
    assert_eq!(bullet.runs[0].style, ConversationInlineStyle::Code);
    assert_eq!(prose("1. 一覧表").text, "一覧表");
    assert_eq!(prose("- [x] done").text, "done");
    assert_eq!(prose("  - nested").text, "nested");
}

#[test]
fn conversation_markdown_uses_commonmark_block_grouping_and_chapter_headings() {
    let source = concat!(
        "第１２章 Overview\n",
        "soft\n",
        "wrapped\n\n",
        "- one\n",
        "- [x] two\n\n",
        "> quote one\n",
        ">\n",
        "> quote two\n\n",
        "```rust\n",
        "let answer = 42;\n",
        "```\n\n",
        "| Name | Value |\n",
        "| --- | ---: |\n",
        "| answer | 42 |\n\n",
        "***\n\n",
        "![preview](image.png)",
    );
    let normalized = normalize_conversation_chapter_headings(source);
    assert!(normalized.starts_with("### 第１２章 Overview\n"));
    assert_eq!(
        normalize_conversation_chapter_headings("第2章foo\n# 第3章 Kept"),
        "第2章foo\n# 第3章 Kept"
    );

    let document = parser::parse_vault_document(&normalized);
    let blocks = conversation_markdown_blocks(&normalized, &document.lines);
    assert!(matches!(
        blocks.first(),
        Some(ConversationMarkdownBlock::Heading { level: 3, .. })
    ));
    assert_eq!(
        blocks.get(1),
        Some(&ConversationMarkdownBlock::Paragraph(
            "soft\nwrapped".into()
        ))
    );
    assert!(matches!(
        blocks.get(2),
        Some(ConversationMarkdownBlock::List(lines)) if lines.len() == 2
    ));
    assert!(matches!(
        blocks.get(3),
        Some(ConversationMarkdownBlock::Quote(lines)) if lines.len() == 3
    ));
    let quote_indices = match &blocks[3] {
        ConversationMarkdownBlock::Quote(indices) => indices,
        _ => unreachable!(),
    };
    assert_eq!(
        conversation_quote_source(&normalized, &document.lines, quote_indices),
        "quote one\n\nquote two"
    );
    let ConversationInlinePiece::Text(paragraph) = &conversation_inline_pieces("soft\nwrapped")[0]
    else {
        panic!("expected multiline paragraph text");
    };
    assert_eq!(paragraph.text, "soft\nwrapped");
    assert_eq!(
        blocks.get(4),
        Some(&ConversationMarkdownBlock::Code {
            language: "rust".into(),
            body: "let answer = 42;".into(),
        })
    );
    assert!(matches!(
        blocks.get(5),
        Some(ConversationMarkdownBlock::Table(lines)) if lines.len() == 3
    ));
    assert_eq!(
        blocks.get(6),
        Some(&ConversationMarkdownBlock::HorizontalRule)
    );
    assert!(matches!(
        blocks.get(7),
        Some(ConversationMarkdownBlock::Image(_))
    ));
}

#[test]
fn conversation_inline_markdown_keeps_styles_links_and_embedded_images() {
    let source = concat!(
        "Plain *subtle* **strong** [web](https://example.com) before ",
        "![shot](.chro-context/shot.png) after"
    );
    let pieces = conversation_inline_pieces(source);
    assert_eq!(pieces.len(), 3);
    let ConversationInlinePiece::Text(before) = &pieces[0] else {
        panic!("expected leading inline text");
    };
    assert_eq!(before.text, "Plain subtle strong web before ");
    assert!(before
        .runs
        .iter()
        .any(|run| run.style == ConversationInlineStyle::Emphasis));
    assert!(before
        .runs
        .iter()
        .any(|run| run.style == ConversationInlineStyle::Bold));
    assert_eq!(before.links.len(), 1);
    assert_eq!(
        before.links[0].action,
        ConversationLinkAction::External("https://example.com".into())
    );
    assert_eq!(&before.text[before.links[0].hit_range.clone()], "web");
    assert_eq!(
        pieces[1],
        ConversationInlinePiece::Image {
            alt: "shot".into(),
            url: ".chro-context/shot.png".into(),
        }
    );
    let ConversationInlinePiece::Text(after) = &pieces[2] else {
        panic!("expected trailing inline text");
    };
    assert_eq!(after.text, " after");

    let heading = conversation_inline_pieces("## [Guide](src/main.rs) and *note*");
    let ConversationInlinePiece::Text(heading) = &heading[0] else {
        panic!("expected heading text");
    };
    assert_eq!(heading.text, "Guide and note");
    assert_eq!(
        heading.links[0].action,
        ConversationLinkAction::File("src/main.rs".into())
    );
}

#[test]
fn conversation_inline_web_addresses_in_code_render_as_interactive_code_links() {
    let pieces = conversation_inline_pieces("Visit `chro-ai.com` or open `README.md`");
    let ConversationInlinePiece::Text(inline) = &pieces[0] else {
        panic!("expected inline text");
    };

    let web_range = inline
        .runs
        .iter()
        .find(|run| run.style == ConversationInlineStyle::CodeLink)
        .expect("scheme-less web address should use the linked-code style")
        .range
        .clone();
    assert_eq!(&inline.text[web_range], "chro-ai.com");
    assert!(inline.runs.iter().any(|run| {
        run.style == ConversationInlineStyle::CodeLink
            && &inline.text[run.range.clone()] == "README.md"
    }));
    assert_eq!(
        inline.links[0].action,
        ConversationLinkAction::External("https://chro-ai.com".into())
    );
    assert_eq!(
        inline.links[1].action,
        ConversationLinkAction::File("README.md".into())
    );
}

/// Research answers list their sources as written-out addresses, with no link
/// syntax around them. Those have to open, and only the address itself may
/// carry the link: the prose around it stays prose.
#[test]
fn conversation_prose_opens_written_out_web_and_email_addresses() {
    let inline = |source: &str| match conversation_inline_pieces(source).remove(0) {
        ConversationInlinePiece::Text(text) => text,
        piece => panic!("expected inline text, got {piece:?}"),
    };
    let painted = |inline: &ConversationInlineText| {
        inline
            .runs
            .iter()
            .map(|run| (inline.text[run.range.clone()].to_string(), run.style))
            .collect::<Vec<_>>()
    };

    let bullet = inline("- https://github.com/echo724/notion2md");
    assert_eq!(bullet.text, "https://github.com/echo724/notion2md");
    assert_eq!(
        bullet.links[0].action,
        ConversationLinkAction::External("https://github.com/echo724/notion2md".into())
    );
    assert_eq!(
        &bullet.text[bullet.links[0].hit_range.clone()],
        "https://github.com/echo724/notion2md"
    );
    assert_eq!(
        painted(&bullet),
        vec![(
            "https://github.com/echo724/notion2md".to_string(),
            ConversationInlineStyle::Link
        )]
    );

    let sentence = inline("詳細は https://example.com/a?b=1 を参照。");
    assert_eq!(
        painted(&sentence),
        vec![
            ("詳細は ".to_string(), ConversationInlineStyle::Body),
            (
                "https://example.com/a?b=1".to_string(),
                ConversationInlineStyle::Link
            ),
            (" を参照。".to_string(), ConversationInlineStyle::Body),
        ]
    );
    assert_eq!(
        sentence.links[0].action,
        ConversationLinkAction::External("https://example.com/a?b=1".into())
    );

    let heading = inline("## 連絡先 support@example.co.jp まで");
    assert_eq!(
        heading.links[0].action,
        ConversationLinkAction::External("mailto:support@example.co.jp".into())
    );
    assert_eq!(
        &heading.text[heading.links[0].hit_range.clone()],
        "support@example.co.jp"
    );
}

#[test]
fn written_out_addresses_end_at_sentence_punctuation_and_skip_plain_prose() {
    let found = |source: &str| {
        bare_external_links(source, 0)
            .into_iter()
            .map(|link| {
                let ConversationLinkAction::External(url) = link.action else {
                    panic!("written-out addresses open externally");
                };
                (source[link.hit_range].to_string(), url)
            })
            .collect::<Vec<_>>()
    };

    assert_eq!(
        found("参考 https://example.com. 以上"),
        vec![(
            "https://example.com".to_string(),
            "https://example.com".to_string()
        )]
    );
    assert_eq!(
        found("参照https://example.com。"),
        vec![(
            "https://example.com".to_string(),
            "https://example.com".to_string()
        )]
    );
    assert_eq!(
        found("(https://en.wikipedia.org/wiki/Rust_(programming_language))"),
        vec![(
            "https://en.wikipedia.org/wiki/Rust_(programming_language)".to_string(),
            "https://en.wikipedia.org/wiki/Rust_(programming_language)".to_string()
        )]
    );
    assert_eq!(
        found("www.example.com へ"),
        vec![(
            "www.example.com".to_string(),
            "https://www.example.com".to_string()
        )]
    );
    assert_eq!(
        found("mailto:user.name+tag@example.co.jp,"),
        vec![(
            "mailto:user.name+tag@example.co.jp".to_string(),
            "mailto:user.name+tag@example.co.jp".to_string()
        )]
    );

    for prose in [
        "README.md を開く",
        "3.14 と 2.71",
        "user@host のログ",
        "javascript:alert(1)",
        "src/main.rs:12:3",
        "xhttps://example.com",
        "chro-ai.com",
    ] {
        assert!(found(prose).is_empty(), "{prose} is prose, not an address");
    }
}

#[test]
fn conversation_select_all_projects_only_rendered_user_and_assistant_text() {
    let markdown = concat!(
        "# Guide **now**\n\n",
        "Paragraph [site](https://example.com) ![shot](shot.png)\n\n",
        "- first *one*\n- second `two`\n\n",
        "> quoted\n\n",
        "| Name | Value |\n| --- | --- |\n| A | **B** |\n\n",
        "```rust\nlet x = 1;\n```\n\n",
        "```mermaid\ngraph TD\n```\n\n",
        "---\n\n![only](only.png)"
    );
    assert_eq!(
        conversation_markdown_plain_text(markdown),
        concat!(
            "Guide now\n\n",
            "Paragraph site\n\n",
            "first one\nsecond two\n\n",
            "quoted\n\n",
            "Name\tValue\nA\tB\n\n",
            "let x = 1;"
        )
    );
}

/// Fit the columns of the one table block in `source`, the way the renderer
/// does: read the block's rows, then fit them to the Markdown column.
fn fitted_table_columns(source: &str, available_width: f32) -> Option<Vec<f32>> {
    let document = parser::parse_vault_document(source);
    let indices = (0..document.lines.len()).collect::<Vec<_>>();
    let rows = conversation_table_rows(source, &document.lines, &indices);
    conversation_table_columns(&rows, available_width)
}

/// A table wider than the Markdown column takes the whole deficit off its
/// widest column until that column matches the next one. Shrinking both in
/// proportion instead wraps a label column that had room to spare, to buy width
/// for a prose column that wraps either way.
#[test]
fn conversation_table_shrinks_the_widest_column_first() {
    let source = concat!(
        "| \u{9805}\u{76ee} | \u{5024} |\n",
        "| --- | --- |\n",
        "| \u{4e0a}\u{306e}\u{30d6}\u{30ed}\u{30c3}\u{30af}\u{306e}ink | ",
        "\u{8aac}\u{660e}\u{304c}\u{9577}\u{304f}\u{7d9a}\u{304f}\u{5217}\u{3067}\u{3001}",
        "\u{3053}\u{3053}\u{3060}\u{3051}\u{304c}\u{6298}\u{308a}\u{8fd4}\u{305b}\u{3070}",
        "\u{3088}\u{3044}\u{3002}\u{8aac}\u{660e}\u{304c}\u{9577}\u{304f}\u{7d9a}\u{304f}",
        "\u{5217}\u{3067}\u{3001}\u{3053}\u{3053}\u{3060}\u{3051}\u{304c}\u{6298}\u{308a}",
        "\u{8fd4}\u{305b}\u{3070}\u{3088}\u{3044}\u{3002} |\n",
    );
    let document = parser::parse_vault_document(source);
    let indices = (0..document.lines.len()).collect::<Vec<_>>();
    let rows = conversation_table_rows(source, &document.lines, &indices);
    let natural = conversation_table_natural_columns(&rows);
    let fitted = conversation_table_columns(&rows, 640.0).expect("the block reports its columns");
    assert!(
        natural.iter().sum::<f32>() > 640.0,
        "the table has to shrink for this test to say anything: {natural:?}"
    );
    assert_eq!(
        fitted[0], natural[0],
        "the label column keeps the width its one line needs: {fitted:?} of {natural:?}"
    );
    assert!(
        fitted[1] < natural[1],
        "the prose column gives up the whole deficit: {fitted:?} of {natural:?}"
    );
    assert!(
        (fitted.iter().sum::<f32>() - 640.0).abs() < 1.0,
        "{fitted:?}"
    );
}

#[test]
fn conversation_table_columns_span_the_message_column_and_favor_text_heavy_cells() {
    let source = concat!(
        "| # | 対応 |\n",
        "| --- | --- |\n",
        "| 1 ヘッダー | ドロワーを追加。4項目とCTA2つ。開閉はフォームのタブと同じ CSS だけの仕組み |\n",
    );
    let columns = fitted_table_columns(source, 640.0).expect("a table block reports its columns");
    assert_eq!(columns.len(), 2);
    assert!(
        (columns.iter().sum::<f32>() - 640.0).abs() < 1.0,
        "the table spans the message column: {columns:?}"
    );
    assert!(
        columns[1] > columns[0] * 2.0,
        "the prose column claims the width its text needs: {columns:?}"
    );

    // Five columns cannot hold their minimum inside the message column, so they
    // stay at the minimum and the row scrolls instead of collapsing further.
    let crowded = "| a | b | c | d | e |\n| --- | --- | --- | --- | --- |\n| 1 | 2 | 3 | 4 | 5 |";
    assert_eq!(fitted_table_columns(crowded, 640.0), Some(vec![160.0; 5]));

    assert_eq!(fitted_table_columns("plain text", 640.0), None);

    // The Markdown column follows the list viewport up to the content cap, and
    // lands on the same column the prose beside it gets: the row spans the
    // viewport, so the message row's own padding is the only inset.
    assert_eq!(conversation_markdown_width(0.0), MARKDOWN_MAX_WIDTH);
    assert_eq!(conversation_markdown_width(4000.0), MARKDOWN_MAX_WIDTH);
    let prose_width =
        |viewport: f32| viewport.min(CONTENT_MAX_WIDTH) - CONVERSATION_MESSAGE_PADDING_X * 2.0;
    assert_eq!(conversation_markdown_width(520.0), prose_width(520.0));
    assert_eq!(conversation_markdown_width(520.0), 494.0);
    assert_eq!(conversation_markdown_width(900.0), prose_width(900.0));
}

#[test]
fn conversation_tables_and_code_match_original_minimums_and_pre_wrap() {
    let source = "| Name | Value |\n| --- | --- |\n| A | B |";
    // Short cells keep the column minimum, then share the column they are laid
    // out in instead of leaving it half empty.
    assert_eq!(
        fitted_table_columns(source, 640.0),
        Some(vec![320.0, 320.0])
    );
    assert_eq!(
        preserve_code_line_whitespace("  let  x\t= 1  "),
        "\u{a0}\u{a0}let\u{a0} x\u{a0}\u{a0}\u{a0}\u{a0}= 1\u{a0}\u{a0}"
    );
    assert_eq!(message_action_transition_opacity(true, 0.0), 0.0);
    assert_eq!(message_action_transition_opacity(true, 1.0), 1.0);
    assert_eq!(message_action_transition_opacity(false, 0.0), 1.0);
    assert_eq!(message_action_transition_opacity(false, 1.0), 0.0);
    assert_eq!(
        approval_selection_boundary(&[true, false, true], &[true, true, true]),
        Some((ApprovalSelectionBoundaryKind::Merge, 1))
    );
    assert_eq!(
        approval_selection_boundary(&[true, true, true], &[true, false, true]),
        Some((ApprovalSelectionBoundaryKind::Split, 1))
    );
    assert_eq!(
        approval_selection_boundary(&[false, false, true], &[false, true, true]),
        None
    );
    assert_eq!(
        approval_selection_boundary_values(ApprovalSelectionBoundaryKind::Merge, 0.0, 6.0, 0.0,),
        (0.0, 6.0)
    );
    let (merge_coverage, merge_radius) =
        approval_selection_boundary_values(ApprovalSelectionBoundaryKind::Merge, 0.0, 6.0, 70.0);
    assert!(merge_coverage > 0.9);
    assert_eq!(merge_radius, 6.0, "corners trail the moving edges by 70ms");
    let (merge_coverage, merge_radius) =
        approval_selection_boundary_values(ApprovalSelectionBoundaryKind::Merge, 0.0, 6.0, 230.0);
    assert_eq!(merge_coverage, 1.0);
    assert_eq!(merge_radius, 0.0);
    let (split_coverage, split_radius) =
        approval_selection_boundary_values(ApprovalSelectionBoundaryKind::Split, 1.0, 0.0, 160.0);
    assert_eq!(split_coverage, 0.0);
    assert_eq!(split_radius, 6.0);
    let hover = approval_hover_geometry(
        ApprovalRowGeometry {
            top: 0.0,
            left: 4.0,
            width: 100.0,
            height: 40.0,
        },
        ApprovalRowGeometry {
            top: 100.0,
            left: 0.0,
            width: 120.0,
            height: 80.0,
        },
        0.5,
    );
    assert!((hover.top - 94.447_7).abs() < 0.001);
    assert!((hover.left - 0.222_1).abs() < 0.001);
    assert!((hover.width - 118.889_5).abs() < 0.001);
    assert!((hover.height - 77.779_1).abs() < 0.001);
    assert!((approval_hover_opacity(0.0, true, 0.5) - 0.684_64).abs() < 0.001);
    assert!((approval_hover_opacity(1.0, false, 0.5) - 0.315_36).abs() < 0.001);
    assert_eq!(
        approval_question_transition_height(100.0, 200.0, 0.0),
        100.0
    );
    assert_eq!(
        approval_question_transition_height(100.0, 200.0, 1.0),
        200.0
    );
    assert!((approval_question_spring_progress(0.5) - 0.962_33).abs() < 0.000_1);
    assert!((approval_question_spring_progress(0.8) - 1.001_348).abs() < 0.000_1);
    let base = gpui::rgba(0x111111ff);
    let highlight = gpui::rgba(0xeeeeeeff);
    assert_eq!(thinking_shimmer_color(base, highlight, 0, 7, 0.0), base);
    assert_ne!(thinking_shimmer_color(base, highlight, 3, 7, 0.5), base);
    assert_eq!(thinking_shimmer_color(base, highlight, 6, 7, 1.0), base);
    assert_ne!(thinking_shimmer_color(base, highlight, 0, 7, 0.22), base);
    assert_eq!(thinking_shimmer_color(base, highlight, 6, 7, 0.22), base);
    assert_ne!(thinking_shimmer_color(base, highlight, 6, 7, 0.78), base);
    assert_eq!(thinking_shimmer_color(base, highlight, 0, 7, 0.78), base);
    // The shimmer paints one text run per character so the label stays one
    // shaped line that can be clamped and ellipsized at the column edge.
    let label = "コードの巻き戻し abc";
    let runs = shimmer_highlights(label, base, highlight, 0.5);
    assert_eq!(runs.len(), label.chars().count());
    assert_eq!(runs.first().map(|(range, _)| range.start), Some(0));
    assert_eq!(runs.last().map(|(range, _)| range.end), Some(label.len()));
    assert!(runs.windows(2).all(|pair| pair[0].0.end == pair[1].0.start));
    assert!(
        runs.iter()
            .all(|(range, _)| label.is_char_boundary(range.start)
                && label.is_char_boundary(range.end))
    );
    let colors: Vec<_> = runs.iter().map(|(_, style)| style.color).collect();
    assert_eq!(colors[0], Some(base.into()));
    assert_ne!(colors[label.chars().count() / 2], Some(base.into()));
    assert_eq!(
        run_with_model_info("Run with Opus 5"),
        Some(("Opus 5", None))
    );
    assert_eq!(
        run_with_model_info("Run with gpt-5.2-codex reasoning effort: high"),
        Some(("gpt-5.2-codex", Some("high")))
    );
    assert_eq!(run_with_model_info("Run with "), None);
    assert!(thinking_toggle_key("Enter"));
    assert!(thinking_toggle_key("space"));
    assert!(!thinking_toggle_key("ArrowDown"));
}

#[test]
fn pane_card_carries_the_chrome_the_docks_no_longer_draw() {
    // The pane is a rounded card; the moat around it is the only thing
    // separating it from the docks. A split pane's tab strip is the card's
    // first row, and its pill tabs are centered in that row.
    assert_eq!(PANE_CARD_RADIUS, 8.0);
    assert_eq!(PANE_GAP, 6.0);
    assert_eq!(TAB_BAR_HEIGHT, 36.0);
    assert_eq!(
        (TAB_HEIGHT, TAB_MIN_WIDTH, TAB_MAX_WIDTH),
        (28.0, 96.0, 200.0)
    );
    assert_eq!((TOP_BAR_HEIGHT - TAB_HEIGHT) / 2.0, 6.0);
    assert_eq!((TAB_BAR_HEIGHT - TAB_HEIGHT) / 2.0, 4.0);
}

#[test]
fn dock_resize_handle_keeps_a_wide_hit_target_and_quiet_visual_line() {
    use super::right_dock::{
        resize_handle_transition_alpha, DOCK_RESIZE_HIT_WIDTH, DOCK_RESIZE_LINE_WIDTH,
        RESIZE_HANDLE_HOVER_ALPHA,
    };

    assert_eq!(DOCK_RESIZE_HIT_WIDTH, 8.0);
    assert_eq!(DOCK_RESIZE_LINE_WIDTH, 1.0);
    assert_eq!(RESIZE_HANDLE_HOVER_ALPHA, 0.46);
    assert_eq!(ui_core::MOTION.fast, 150);
    assert_eq!(resize_handle_transition_alpha(true, 0.0), 0.0);
    assert_eq!(resize_handle_transition_alpha(true, 1.0), 0.46);
    assert_eq!(resize_handle_transition_alpha(false, 0.0), 0.46);
    assert_eq!(resize_handle_transition_alpha(false, 1.0), 0.0);
}

#[test]
fn persisted_markdown_images_resolve_to_the_backend_proxy_without_touching_external_urls() {
    let path = ".chro-context/preview.png".to_string();
    let mut metadata = HashMap::new();
    metadata.insert(
        path.clone(),
        ImageMetadataState::Ready(backend_protocol::ImageMetadataResponse {
            exists: true,
            id: None,
            path: Some(path.clone()),
            proxy_url: Some("http://127.0.0.1:31337/rpc/images/id/file".into()),
            file_name: Some("preview.png".into()),
            size_bytes: Some(4),
            format: Some("png".into()),
        }),
    );
    assert_eq!(
        resolve_markdown_image_urls(
            "![preview](.chro-context/preview.png) ![web](https://example.com/a.png)",
            &metadata,
        ),
        "![preview](http://127.0.0.1:31337/rpc/images/id/file) ![web](https://example.com/a.png)"
    );
    assert_eq!(
        conversation_markdown_image_state(
            "http://127.0.0.1:31337/rpc/images/id/file",
            "preview",
            &metadata,
            ResolvedLocalImage::Missing,
        ),
        ConversationMarkdownImage::Ready {
            url: "http://127.0.0.1:31337/rpc/images/id/file".into(),
            label: "preview.png".into(),
            format: Some("png".into()),
        }
    );
    assert_eq!(
        conversation_markdown_image_state(
            "/var/folders/T/worktrees/ch/f8dd-task/.chro-context/preview.png",
            "preview",
            &metadata,
            ResolvedLocalImage::Missing,
        ),
        ConversationMarkdownImage::Ready {
            url: "http://127.0.0.1:31337/rpc/images/id/file".into(),
            label: "preview.png".into(),
            format: Some("png".into()),
        },
        "the absolute worktree spelling the agent echoes back names the same attachment"
    );
    assert_eq!(
        conversation_markdown_image_state(
            ".chro-context/unknown.png",
            "",
            &metadata,
            ResolvedLocalImage::Missing
        ),
        ConversationMarkdownImage::Loading {
            label: "unknown.png".into(),
        }
    );
}

#[test]
fn agent_images_render_as_content_from_the_web_or_a_resolved_local_file() {
    let metadata = HashMap::new();
    assert_eq!(
        conversation_markdown_image_state(
            "https://example.com/shot.png",
            "before and after",
            &metadata,
            ResolvedLocalImage::Missing,
        ),
        ConversationMarkdownImage::Content {
            url: "https://example.com/shot.png".into(),
            label: "before and after".into(),
            open_path: None,
        }
    );
    assert_eq!(
        conversation_markdown_image_state(
            "/tmp/shots/kp2.png",
            "before and after",
            &metadata,
            ResolvedLocalImage::Missing,
        ),
        ConversationMarkdownImage::Missing {
            label: "before and after".into(),
        },
        "an unresolved local image keeps its label until the file is found"
    );
    let local = ResolvedLocalImage::Found {
        url: "http://127.0.0.1:4310/rpc/filesystem/workspace-binary-file?abs_path=%2Ftmp%2Fshots&relative_path=kp2.png".into(),
        absolute_path: "/tmp/shots/kp2.png".into(),
    };
    assert_eq!(
        conversation_markdown_image_state("/tmp/shots/kp2.png", "", &metadata, local.clone(),),
        ConversationMarkdownImage::Content {
            url: "http://127.0.0.1:4310/rpc/filesystem/workspace-binary-file?abs_path=%2Ftmp%2Fshots&relative_path=kp2.png".into(),
            label: "/tmp/shots/kp2.png".into(),
            open_path: Some("/tmp/shots/kp2.png".into()),
        }
    );
}

#[test]
fn fork_origin_uses_materialized_source_and_losslessly_parses_optional_anchor() {
    let source_task_id = backend_protocol::TaskId::from_uuid(Uuid::from_u128(2));
    let anchor_run_id = backend_protocol::RunId::from_uuid(Uuid::from_u128(3));
    let timestamp = "2026-08-01T12:00:00Z".parse().unwrap();
    let refs = vec![backend_protocol::TaskContextRef {
        id: Uuid::from_u128(1),
        task_id: backend_protocol::TaskId::from_uuid(Uuid::from_u128(4)),
        task_session_id: None,
        task_run_id: None,
        kind: "fork".into(),
        target_task_id: Some(source_task_id),
        target_session_id: None,
        path: None,
        branch: None,
        mode: "native".into(),
        label: Some("Original session".into()),
        metadata_json: Some(format!(r#"{{"run_id":"{anchor_run_id}"}}"#)),
        sort_order: 0,
        created_at: timestamp,
        updated_at: timestamp,
    }];
    let edge = conversation_fork_origin_state(&refs).unwrap();
    assert_eq!(edge.source_task_id, source_task_id);
    assert_eq!(edge.anchor_run_id, Some(anchor_run_id));
    assert_eq!(edge.mode, "native");
    assert_eq!(edge.label.as_deref(), Some("Original session"));
}

#[test]
fn diff_reveal_matches_scope_normalized_path_and_fresh_tokens() {
    let run_scope =
        backend_protocol::GitScope::Run(backend_protocol::RunId::from_uuid(Uuid::from_u128(1)));
    let other_scope =
        backend_protocol::GitScope::Run(backend_protocol::RunId::from_uuid(Uuid::from_u128(2)));
    let request = DiffRevealRequest {
        scope: run_scope,
        path: "/src/app.ts".into(),
        token: 4,
    };
    let paths = vec!["src/other.ts".into(), "/src/app.ts".into()];

    assert_eq!(
        resolve_diff_reveal_path(Some(&request), run_scope, &paths, 3),
        Some((1, "/src/app.ts".into(), 4))
    );
    assert_eq!(
        resolve_diff_reveal_path(Some(&request), other_scope, &paths, 3),
        None
    );
    assert_eq!(
        resolve_diff_reveal_path(Some(&request), run_scope, &paths, 4),
        None
    );
}

#[test]
fn diff_reveal_stays_unresolved_until_the_streamed_path_arrives() {
    let scope = backend_protocol::GitScope::Project(backend_protocol::ProjectId::from_uuid(
        Uuid::from_u128(1),
    ));
    let request = DiffRevealRequest {
        scope,
        path: "src/app.ts".into(),
        token: 1,
    };
    assert_eq!(
        resolve_diff_reveal_path(Some(&request), scope, &[], 0),
        None
    );
    assert_eq!(
        resolve_diff_reveal_path(Some(&request), scope, &["src/app.ts".to_string()], 0,),
        Some((0, "src/app.ts".into(), 1))
    );
}

#[test]
fn diff_reveal_settles_after_three_aligned_frames_at_a_stable_height() {
    let mut settler = DiffRevealSettler::default();
    assert!(!settler.observe(true, 100.0));
    assert!(!settler.observe(true, 100.0));
    assert!(settler.observe(true, 100.0));

    assert!(!settler.observe(true, 120.0));
    assert!(!settler.observe(false, 120.0));
    assert!(!settler.observe(true, 120.0));
    assert!(!settler.observe(true, 120.0));
    assert!(settler.observe(true, 120.0));
}

#[test]
fn diff_image_detection_matches_the_original_shared_media_set() {
    for path in [
        "shot.PNG",
        "assets/photo.jpeg",
        "vector.svg",
        "old\\scan.TIFF",
        "icon.ico",
        "frame.avif",
    ] {
        assert!(is_diff_image_path(path), "{path}");
    }
    for path in [".png", "movie.mp4", "photo.heic", "README", "folder/image"] {
        assert!(!is_diff_image_path(path), "{path}");
    }
}

#[test]
fn source_control_row_splits_name_from_directory_and_names_its_change() {
    let row = |path: &str, status, untracked| ReviewFileRow {
        path: path.into(),
        status,
        staged: false,
        untracked,
        additions: 0,
        deletions: 0,
    };
    use backend_protocol::FileChangeStatus as S;
    let nested = row("apps/desktop/src/main.rs", Some(S::Modified), false);
    assert_eq!(nested.file_name(), "main.rs");
    assert_eq!(nested.directory(), Some("apps/desktop/src"));
    let root = row("README.md", Some(S::Added), false);
    assert_eq!(root.file_name(), "README.md");
    assert_eq!(root.directory(), None);

    for (status, untracked, kind, glyph, description) in [
        (
            Some(S::Added),
            false,
            ReviewChangeKind::Added,
            "plus",
            T::ChangeKindAdded,
        ),
        (
            None,
            true,
            ReviewChangeKind::Untracked,
            "plus",
            T::ChangeKindUntracked,
        ),
        (
            Some(S::Added),
            true,
            ReviewChangeKind::Untracked,
            "plus",
            T::ChangeKindUntracked,
        ),
        (
            Some(S::Modified),
            false,
            ReviewChangeKind::Modified,
            "circle-filled",
            T::ChangeKindModified,
        ),
        (
            Some(S::Deleted),
            false,
            ReviewChangeKind::Deleted,
            "minus",
            T::ChangeKindDeleted,
        ),
        (
            Some(S::Renamed),
            false,
            ReviewChangeKind::Renamed,
            "arrow-right",
            T::ChangeKindRenamed,
        ),
        (
            Some(S::Copied),
            false,
            ReviewChangeKind::Copied,
            "arrow-right",
            T::ChangeKindCopied,
        ),
        (
            Some(S::TypeChange),
            false,
            ReviewChangeKind::TypeChange,
            "circle-filled",
            T::ChangeKindTypeChanged,
        ),
        (
            None,
            false,
            ReviewChangeKind::Unknown,
            "circle-filled",
            T::ChangeKindChanged,
        ),
    ] {
        let change = row("a.rs", status, untracked).change_kind();
        assert_eq!(change, kind);
        assert_eq!(change.badge_glyph(), glyph);
        assert_eq!(change.description(), description);
    }
}

#[test]
fn source_control_view_mode_accepts_only_the_original_tree_value() {
    let mut state = serde_json::Map::new();
    assert!(!source_control_tree_mode(&state));
    state.insert(
        super::SOURCE_CONTROL_VIEW_MODE_KEY.into(),
        serde_json::Value::String("tree".into()),
    );
    assert!(source_control_tree_mode(&state));
    state.insert(
        super::SOURCE_CONTROL_VIEW_MODE_KEY.into(),
        serde_json::Value::String("future".into()),
    );
    assert!(!source_control_tree_mode(&state));
}

#[test]
fn file_tree_storage_key_matches_the_original_btoa_contract() {
    assert_eq!(
        file_tree_storage_key("/Users/test/project/"),
        Some("files-tree-state-L1VzZXJzL3Rlc3QvcHJvamVjdA==".into())
    );
    assert_eq!(
        file_tree_storage_key(r"C:\work\chro"),
        Some("files-tree-state-Qzovd29yay9jaHJv".into())
    );
    assert_eq!(file_tree_storage_key("/Users/test/日本語"), None);
}

#[test]
fn file_view_dispatch_covers_original_image_pdf_video_and_markdown_families() {
    assert!(is_image_path("assets/hero.WEBP"));
    assert!(is_pdf_path("spec.PDF"));
    assert!(is_video_path("demo.mov"));
    assert!(is_markdown_path("README.mdx"));
    assert!(is_direct_binary_view_path("demo.mp4"));
    assert!(!is_direct_binary_view_path("src/main.rs"));
    assert!(super::file_error_is_unsupported_binary(
        "file contains binary data"
    ));
    assert!(super::file_error_is_unsupported_binary(
        "invalid UTF-8 sequence"
    ));
    assert!(!super::file_error_is_unsupported_binary(
        "temporary server failure"
    ));
}

#[test]
fn skills_panel_maps_only_workspace_packages_into_visible_tree_paths() {
    assert_eq!(
        super::skill_tree_path(
            r"C:\work\notes\.agents\skills\review",
            Some(r"C:\work\notes\")
        ),
        Some("/.agents/skills/review".into())
    );
    assert_eq!(
        super::skill_tree_path("/Users/me/.codex/skills/x", Some("/work/notes")),
        None
    );
    assert!(super::tree_path_contains_hidden("/.agents/skills/review"));
    assert!(!super::tree_path_contains_hidden("/skills/review"));
    assert!(super::skill_is_workspace(
        &backend_protocol::SkillSource::WorkspaceAgents
    ));
    assert!(!super::skill_is_workspace(
        &backend_protocol::SkillSource::UserCodex
    ));
}

#[test]
fn codemirror_ipc_preserves_utf16_selection_and_rejects_unsafe_links() {
    let content = "a🤖b\n日本語";
    let message = serde_json::json!({
        "type": "editor-change",
        "content": content,
        "anchor": 1,
        "head": 3,
    })
    .to_string();
    assert_eq!(
        super::parse_codemirror_ipc_message(message),
        Some(super::CodeMirrorIpcEvent::Change {
            content: content.into(),
            anchor: 1,
            head: 3,
        })
    );
    assert_eq!(super::utf16_range_to_byte_range(content, 1, 3), 1..5);
    assert_eq!(
        super::editor_selection_from_utf16(content, 1, 3),
        editor_view::TextSelection { anchor: 1, head: 2 }
    );
    assert_eq!(
        super::resolve_editor_workspace_path("notes/daily/today.md", "../assets/a.png#x"),
        Some("notes/assets/a.png".into())
    );
    assert_eq!(
        super::resolve_editor_workspace_path("notes/today.md", "../../outside"),
        None
    );
    assert_eq!(
        super::resolve_editor_workspace_path("notes/today.md", "https://example.com"),
        None
    );
    assert_eq!(
        super::parse_codemirror_ipc_message(
            serde_json::json!({
                "type": "embed-click",
                "path": "Design",
                "embedType": "note",
            })
            .to_string()
        ),
        Some(super::CodeMirrorIpcEvent::EmbedLink {
            path: "Design".into(),
            embed_type: Some("note".into()),
        })
    );
    assert_eq!(
        super::editor_markdown_link_name("folder/Design.md#decisions"),
        Some(("Design".into(), "Design.md".into()))
    );
    assert_eq!(super::editor_markdown_link_name("#decisions"), None);
    assert_eq!(
        super::parse_html_preview_ipc_message(
            serde_json::json!({
                "type": "chro:preview-link",
                "href": "../guide.html#part",
                "url": "http://127.0.0.1/guide.html#part",
                "local": true
            })
            .to_string()
        ),
        Some(super::HtmlPreviewIpcEvent::Link {
            href: "../guide.html#part".into(),
            url: "http://127.0.0.1/guide.html#part".into(),
            local: true,
        })
    );
    let local_link = super::HtmlPreviewIpcEvent::Link {
        href: "../my%20guide.md?v=2#part".into(),
        url: "http://127.0.0.1/my%20guide.md?v=2#part".into(),
        local: true,
    };
    assert_eq!(
        super::resolve_html_preview_link(&local_link, "docs/site/index.html"),
        Some(super::HtmlPreviewLinkTarget::File(
            "docs/my guide.md".into()
        ))
    );
    let external_link = super::HtmlPreviewIpcEvent::Link {
        href: "mailto:hello@example.com".into(),
        url: "mailto:hello@example.com".into(),
        local: false,
    };
    assert_eq!(
        super::resolve_html_preview_link(&external_link, "docs/index.html"),
        Some(super::HtmlPreviewLinkTarget::External(
            "mailto:hello@example.com".into()
        ))
    );
    let same_origin_absolute = super::HtmlPreviewIpcEvent::Link {
        href: "http://127.0.0.1/rpc/assets/guide.md".into(),
        url: "http://127.0.0.1/rpc/assets/guide.md".into(),
        local: true,
    };
    assert_eq!(
        super::resolve_html_preview_link(&same_origin_absolute, "docs/index.html"),
        None
    );
    assert_eq!(
        super::parse_html_preview_ipc_message(
            serde_json::json!({ "type": "chro:preview-exit-fullscreen" }).to_string()
        ),
        Some(super::HtmlPreviewIpcEvent::ExitFullscreen)
    );
    assert_eq!(
        super::parse_html_preview_ipc_message(
            serde_json::json!({ "type": "unknown", "href": "guide.html" }).to_string()
        ),
        None
    );
}

#[test]
fn markdown_document_titles_follow_the_original_hidden_extension_rules() {
    assert_eq!(super::markdown_document_title("docs/My note.md"), "My note");
    assert_eq!(super::markdown_document_title("README.mdx"), "README");
    assert_eq!(
        super::markdown_title_file_name("docs/old.markdown", "New title"),
        "New title.markdown"
    );
    assert_eq!(
        super::markdown_title_file_name("docs/old.md", "New title.txt"),
        "New title.txt"
    );
}

#[test]
fn editor_settings_follow_the_original_discrete_choices() {
    assert_eq!(super::adjacent_editor_font_size(15, -1), 14);
    assert_eq!(super::adjacent_editor_font_size(15, 1), 16);
    assert_eq!(super::adjacent_editor_font_size(17, -1), 16);
    assert_eq!(super::adjacent_editor_font_size(17, 1), 18);
    assert_eq!(super::adjacent_editor_font_size(12, -1), 12);
    assert_eq!(super::adjacent_editor_font_size(32, 1), 32);

    assert_eq!(super::adjacent_editor_line_height(1.6, -1), 1.5);
    assert_eq!(super::adjacent_editor_line_height(1.6, 1), 1.8);
    assert_eq!(super::adjacent_editor_line_height(0.9, -1), 0.9);
    assert_eq!(super::adjacent_editor_line_height(2.5, 1), 2.5);

    let config = backend_protocol::EditorConfig::default();
    assert_eq!(
        super::file_editor_presentation(editor_view::DocumentKind::Prose, &config),
        (false, 15.0, 24.0)
    );
    assert_eq!(
        super::file_editor_presentation(editor_view::DocumentKind::Text, &config),
        (true, 14.0, 22.4)
    );
}

#[test]
fn excalidraw_ipc_accepts_only_bounded_scene_documents() {
    let document = empty_excalidraw_document();
    assert!(is_excalidraw_document(&document));
    let message = serde_json::json!({
        "type": "excalidraw-change",
        "document": document,
    })
    .to_string();
    assert_eq!(
        parse_excalidraw_ipc_document(&message),
        Some(empty_excalidraw_document())
    );
    assert!(
        parse_excalidraw_ipc_document(r#"{"type":"excalidraw-change","document":"{}"}"#).is_none()
    );
    assert_eq!(
        normalized_excalidraw_document("not json"),
        empty_excalidraw_document()
    );
    assert_eq!(
        decode_image_data_url("data:image/png;base64,SGVsbG8=", "image/png"),
        Some(b"Hello".to_vec())
    );
    assert!(decode_image_data_url("data:text/plain;base64,SGVsbG8=", "image/png").is_none());
}

#[test]
fn excalidraw_assets_keep_embedded_fallback_until_upload_succeeds() {
    let upload = super::ExcalidrawAssetUpload {
        resource: super::FileResourceKey::new(
            backend_protocol::WorkspaceScope::Project(backend_protocol::ProjectId::from_uuid(
                Uuid::from_u128(7),
            )),
            "drawing.excalidraw",
        )
        .unwrap(),
        file_id: "asset-1".into(),
        relative_path: "drawing.excalidraw.images/asset-1.png".into(),
        mime_type: "image/png".into(),
        bytes: b"image".to_vec(),
    };
    let pending = serde_json::json!({
        "type": "excalidraw",
        "version": 2,
        "elements": [],
        "appState": {},
        "files": {
            "asset-1": {
                "id": "asset-1",
                "mimeType": "image/png",
                "dataURL": "data:image/png;base64,aW1hZ2U="
            }
        },
        "fileRefs": {
            "asset-1": {
                "path": "drawing.excalidraw.images/asset-1.png",
                "mimeType": "image/png"
            }
        }
    })
    .to_string();

    let failed = super::settled_excalidraw_asset_document(&pending, &upload, false).unwrap();
    let failed: serde_json::Value = serde_json::from_str(&failed).unwrap();
    assert!(failed["files"]["asset-1"].is_object());
    assert!(failed["fileRefs"].get("asset-1").is_none());

    let saved = super::settled_excalidraw_asset_document(&pending, &upload, true).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert!(saved["files"].get("asset-1").is_none());
    assert_eq!(
        saved["fileRefs"]["asset-1"]["path"],
        "drawing.excalidraw.images/asset-1.png"
    );
}

#[test]
fn gallery_grid_matches_the_original_responsive_minimum_and_gap() {
    let unmeasured = super::gallery_grid_layout(0.0);
    assert_eq!(unmeasured.columns, 1);
    assert_eq!(unmeasured.tile_size, 160.0);
    assert_eq!(unmeasured.row_height, 172.0);

    let two_columns = super::gallery_grid_layout(332.0);
    assert_eq!(two_columns.columns, 2);
    assert_eq!(two_columns.tile_size, 160.0);
    assert_eq!(two_columns.row_height, 172.0);

    let wide = super::gallery_grid_layout(1_000.0);
    assert_eq!(wide.columns, 5);
    assert!((wide.tile_size - 190.4).abs() < f32::EPSILON);
    assert!((wide.row_height - 202.4).abs() < f32::EPSILON);
}

#[test]
fn beta_opt_out_can_disable_but_never_force_enable() {
    let mut disabled = std::collections::BTreeSet::new();
    assert!(!super::resolved_feature_flag(&disabled, "flag", false));
    assert!(super::resolved_feature_flag(&disabled, "flag", true));
    disabled.insert("flag".into());
    assert!(!super::resolved_feature_flag(&disabled, "flag", true));
    assert!(!super::resolved_feature_flag(&disabled, "flag", false));
}

#[test]
fn keyboard_ownership_follows_the_frontmost_surface() {
    let tab_id = TabId(Uuid::from_u128(71));
    let terminal_id = Uuid::from_u128(72);
    let session = super::TabKind::Session {
        task_id: None,
        run_id: None,
    };
    let terminal = super::TabKind::Terminal {
        terminal_id,
        cwd: "/tmp".into(),
    };
    let file = super::TabKind::File {
        path: "README.md".into(),
        task_run_id: None,
    };

    assert_eq!(
        super::keyboard_owner(false, false, Some((tab_id, &session))),
        super::KeyboardOwner::Composer(tab_id)
    );
    assert_eq!(
        super::keyboard_owner(false, false, Some((tab_id, &super::TabKind::Overview))),
        super::KeyboardOwner::Composer(tab_id)
    );
    assert_eq!(
        super::keyboard_owner(false, false, Some((tab_id, &terminal))),
        super::KeyboardOwner::Terminal(terminal_id)
    );
    // Surfaces without a text field, and a window with no tab at all, leave the
    // keyboard with the workspace rather than with nothing.
    assert_eq!(
        super::keyboard_owner(false, false, Some((tab_id, &file))),
        super::KeyboardOwner::Workspace
    );
    assert_eq!(
        super::keyboard_owner(false, false, None),
        super::KeyboardOwner::Workspace
    );
    // Overlays take precedence over the tab underneath, and the settings modal
    // covers the command palette.
    assert_eq!(
        super::keyboard_owner(false, true, Some((tab_id, &session))),
        super::KeyboardOwner::CommandPalette
    );
    assert_eq!(
        super::keyboard_owner(true, true, Some((tab_id, &session))),
        super::KeyboardOwner::Settings
    );
}

#[test]
fn tab_and_shift_tab_traverse_focus_but_modified_tab_does_not() {
    let tab = |modifiers: gpui::Modifiers| gpui::Keystroke {
        modifiers,
        key: "tab".into(),
        key_char: Some("\t".into()),
    };
    assert_eq!(
        super::focus_traversal(&tab(gpui::Modifiers::default())),
        Some(super::FocusTraversal::Next)
    );
    assert_eq!(
        super::focus_traversal(&tab(gpui::Modifiers::shift())),
        Some(super::FocusTraversal::Previous)
    );
    assert_eq!(
        super::focus_traversal(&tab(gpui::Modifiers::control())),
        None
    );
    assert_eq!(
        super::focus_traversal(&tab(gpui::Modifiers::command())),
        None
    );
    assert_eq!(
        super::focus_traversal(&gpui::Keystroke {
            modifiers: gpui::Modifiers::default(),
            key: "a".into(),
            key_char: Some("a".into()),
        }),
        None
    );
}

#[test]
fn only_characterless_unmodified_keystrokes_are_dead_ends() {
    let keystroke =
        |key: &str, key_char: Option<&str>, modifiers: gpui::Modifiers| gpui::Keystroke {
            modifiers,
            key: key.into(),
            key_char: key_char.map(str::to_string),
        };
    let none = gpui::Modifiers::default();

    // These reach AppKit as an unhandled command and end in the alert sound.
    assert!(super::unhandled_keystroke_is_dead_end(&keystroke(
        "backspace",
        None,
        none
    )));
    assert!(super::unhandled_keystroke_is_dead_end(&keystroke(
        "escape", None, none
    )));
    assert!(super::unhandled_keystroke_is_dead_end(&keystroke(
        "up", None, none
    )));
    assert!(super::unhandled_keystroke_is_dead_end(&keystroke(
        "backspace",
        None,
        gpui::Modifiers::shift()
    )));

    // Characters must stay available to the input context, or typing and IME
    // composition stop working.
    assert!(!super::unhandled_keystroke_is_dead_end(&keystroke(
        "space",
        Some(" "),
        none
    )));
    assert!(!super::unhandled_keystroke_is_dead_end(&keystroke(
        "enter",
        Some("\n"),
        none
    )));
    assert!(!super::unhandled_keystroke_is_dead_end(&keystroke(
        "a",
        Some("a"),
        none
    )));

    // Modified keystrokes may still belong to a menu equivalent or the system.
    assert!(!super::unhandled_keystroke_is_dead_end(&keystroke(
        "`",
        None,
        gpui::Modifiers::command()
    )));
    assert!(!super::unhandled_keystroke_is_dead_end(&keystroke(
        "up",
        None,
        gpui::Modifiers::control()
    )));
}

fn worktree_entry(
    name: &str,
    project: Option<&str>,
    activity: backend_protocol::WorktreeActivity,
) -> backend_protocol::WorktreeEntryInfo {
    backend_protocol::WorktreeEntryInfo {
        path: format!("/wt/{name}"),
        name: name.to_owned(),
        modified_at: None,
        project: project.map(str::to_owned),
        activity,
    }
}

fn worktree_panel(
    entries: Vec<backend_protocol::WorktreeEntryInfo>,
) -> super::WorktreeDiagnosticsPanelState {
    super::WorktreeDiagnosticsPanelState {
        load: super::WorktreeDiagnosticsLoadState::Ready(
            crate::services::WorktreeDiagnosticsPayload {
                info: backend_protocol::WorktreeInfoResponse {
                    base_dir: "/wt".into(),
                    entries,
                },
                sizes: crate::services::WorktreeSizesState::Loading,
            },
        ),
        ..super::WorktreeDiagnosticsPanelState::default()
    }
}

fn sample_worktree_panel() -> super::WorktreeDiagnosticsPanelState {
    worktree_panel(vec![
        worktree_entry(
            "ch/1b01-chro-orig",
            Some("chro-gpui"),
            backend_protocol::WorktreeActivity::Finished,
        ),
        worktree_entry(
            "ch/97a9-vm",
            Some("chro-gpui"),
            backend_protocol::WorktreeActivity::Active,
        ),
        worktree_entry(
            "ch/5c5c-gog",
            Some("ai-workspace"),
            backend_protocol::WorktreeActivity::Finished,
        ),
        worktree_entry(
            "ch/1786-orphan",
            None,
            backend_protocol::WorktreeActivity::Unknown,
        ),
    ])
}

#[test]
fn worktree_filters_narrow_the_listing_to_one_project_and_its_finished_work() {
    let mut panel = sample_worktree_panel();
    assert_eq!(panel.visible_paths().len(), 4);

    panel.project_filter = Some("chro-gpui".into());
    assert_eq!(
        panel.visible_paths(),
        vec!["/wt/ch/1b01-chro-orig", "/wt/ch/97a9-vm"]
    );

    panel.finished_only = true;
    assert_eq!(panel.visible_paths(), vec!["/wt/ch/1b01-chro-orig"]);
}

#[test]
fn a_directory_with_no_task_never_counts_as_finished() {
    let mut panel = sample_worktree_panel();
    panel.finished_only = true;
    assert!(!panel
        .visible_paths()
        .contains(&"/wt/ch/1786-orphan".to_owned()));
}

#[test]
fn narrowing_the_filters_drops_selections_the_user_can_no_longer_see() {
    let mut panel = sample_worktree_panel();
    panel.selected_paths = panel.visible_paths().into_iter().collect();

    panel.project_filter = Some("chro-gpui".into());
    panel.finished_only = true;
    panel.drop_hidden_selections();

    assert_eq!(
        panel.selected_visible_paths(),
        vec!["/wt/ch/1b01-chro-orig"]
    );
    assert_eq!(
        panel.selected_paths,
        std::collections::HashSet::from(["/wt/ch/1b01-chro-orig".to_owned()])
    );
}

#[test]
fn the_project_filter_row_lists_every_owning_project_once() {
    let panel = sample_worktree_panel();
    assert_eq!(panel.projects(), vec!["ai-workspace", "chro-gpui"]);
    assert_eq!(panel.project_entry_count("chro-gpui"), 2);
}

#[test]
fn worktree_rows_read_out_their_project_and_task_state() {
    let locale = ui_core::i18n::Locale::En;
    assert_eq!(
        super::worktree_entry_label(
            &worktree_entry(
                "ch/1b01-chro-orig",
                Some("chro-gpui"),
                backend_protocol::WorktreeActivity::Finished
            ),
            locale
        ),
        "ch/1b01-chro-orig, chro-gpui, Finished"
    );
    assert_eq!(
        super::worktree_entry_label(
            &worktree_entry(
                "ch/1786-orphan",
                None,
                backend_protocol::WorktreeActivity::Unknown
            ),
            locale
        ),
        "ch/1786-orphan, No task"
    );
}

#[test]
fn composer_uses_auto_until_task_runs_have_loaded() {
    assert_eq!(
        super::composer_task_message_mode(None, true),
        backend_protocol::TaskMessageMode::Auto
    );
}

#[test]
fn cancelling_creation_disables_stop_until_the_returned_run_is_cancelled() {
    use super::PendingPromptPhase;
    assert!(!PendingPromptPhase::Creating.is_stopping());
    assert!(PendingPromptPhase::CancellingCreate.is_stopping());
    assert!(PendingPromptPhase::Stopping { run_id: None }.is_stopping());
    assert!(!PendingPromptPhase::Running {
        run_id: backend_protocol::RunId::from_uuid(uuid::Uuid::from_u128(1)),
    }
    .is_stopping());
}

#[test]
fn prose_layout_and_search_reveal_follow_the_displayed_body() {
    assert!(!is_markdown_path("note.txt"));
    assert!(is_markdown_path("note.markdown"));
    let content = "---\ntitle: hello\n---\nFirst\n日本語\nLast";
    assert_eq!(editor_reveal_offset(content, 5, true), 6);
    assert_eq!(editor_reveal_offset(content, 2, true), 0);
    assert_eq!(
        editor_reveal_offset(content, 5, false),
        line_start_utf16(content, 5)
    );
}

#[test]
fn file_errors_use_the_reference_friendly_messages() {
    assert_eq!(
        super::file_error_message_key("workspace file failed: 400: target is not a file"),
        Some(ui_core::i18n::TranslationKey::FileSelectFile)
    );
    assert_eq!(
        super::file_error_message_key("path does not exist"),
        Some(ui_core::i18n::TranslationKey::FileNotFound)
    );
    assert_eq!(super::file_error_message_key("permission denied"), None);
}

#[test]
fn composer_session_atom_preserves_title_and_preview_identity() {
    let mut draft = crate::drafts::StoredPromptDraft::plain_text("", 1);
    let task_id = "bd7a332a-897c-4f4c-9f4b-b477c9bcf808";
    let title = "A session title with more than twenty-four characters";
    draft.add_session_at(0, task_id, Some("feature/x".into()), title.into(), 2);
    let atoms = super::ChroShell::composer_inline_atoms(&draft);
    assert_eq!(atoms.len(), 1);
    assert_eq!(atoms[0].label.as_ref(), "@A session title with mor…");
    assert_eq!(
        atoms[0].tooltip.as_ref().map(|text| text.as_ref()),
        Some(title)
    );
    let part: crate::drafts::PromptPart = serde_json::from_str(&atoms[0].payload).unwrap();
    assert!(
        matches!(part, crate::drafts::PromptPart::Session { task_id: id, title: Some(stored), .. } if id == task_id && stored == title)
    );
}

#[test]
fn prose_header_controls_follow_source_expansion_and_property_editing() {
    // Name every user-visible combination; collapsed/source modes hide the
    // property editor even if an unfinished addition remains in view state.
    for (name, source, expanded, adding, expected) in [
        ("expanded", false, true, false, (true, true, false, "code")),
        ("adding", false, true, true, (true, false, true, "code")),
        (
            "collapsed",
            false,
            false,
            false,
            (false, false, false, "code"),
        ),
        (
            "collapsed addition",
            false,
            false,
            true,
            (false, false, false, "code"),
        ),
        (
            "source expanded",
            true,
            true,
            false,
            (false, false, false, "layout-list"),
        ),
        (
            "source addition",
            true,
            true,
            true,
            (false, false, false, "layout-list"),
        ),
        (
            "source collapsed",
            true,
            false,
            false,
            (false, false, false, "layout-list"),
        ),
        (
            "source collapsed addition",
            true,
            false,
            true,
            (false, false, false, "layout-list"),
        ),
    ] {
        let controls = super::FrontmatterHeaderControls::new(source, expanded, adding);
        assert_eq!(
            (
                controls.properties,
                controls.add,
                controls.cancel,
                controls.source_icon
            ),
            expected,
            "case {name}"
        );
        use gpui::AssetSource;
        assert!(
            crate::icons::Icons
                .load(&format!("icons/{}.svg", controls.source_icon))
                .unwrap()
                .is_some(),
            "case {name}: source-toggle icon must load"
        );
    }
}

#[test]
fn html_preview_annotation_events_accumulate_and_send_one_pass() {
    use super::{HtmlPreviewIpcEvent, PreviewAnnotationsState};
    let mut state = PreviewAnnotationsState {
        active: true,
        ..PreviewAnnotationsState::default()
    };
    assert!(state.take_page("page.html").is_none());
    assert!(state.active, "an empty send leaves annotation mode active");
    for (name, message, expected) in [
        (
            "ready",
            "chro:annotate-ready",
            HtmlPreviewIpcEvent::AnnotateReady,
        ),
        (
            "exit",
            "chro:annotate-exit",
            HtmlPreviewIpcEvent::AnnotateExit,
        ),
    ] {
        assert_eq!(
            super::parse_html_preview_ipc_message(serde_json::json!({"type": message}).to_string()),
            Some(expected),
            "case {name}"
        );
    }
    for (index, viewport) in [
        Some(serde_json::json!({"width": 1280, "height": 800})),
        None,
    ]
    .into_iter()
    .enumerate()
    {
        let event = super::parse_html_preview_ipc_message(
            serde_json::json!({
                "type": "chro:annotate-add",
                "note": {
                    "selector": format!("#item-{index}"), "element": "h1",
                    "rect": {"x": 1, "y": 2, "width": 30, "height": 40},
                    "comment": format!("note {index}"),
                },
                "viewport": viewport,
            })
            .to_string(),
        )
        .expect("valid page annotation");
        let HtmlPreviewIpcEvent::AnnotateAdd { note, viewport } = event else {
            panic!("annotation {index} was routed as a different event");
        };
        state.add_note(*note, viewport);
    }
    let page = state.take_page("page.html").expect("nonempty pass sends");
    assert_eq!(page.path, "page.html");
    assert_eq!(
        page.notes
            .iter()
            .map(|note| note.comment.as_str())
            .collect::<Vec<_>>(),
        ["note 0", "note 1"]
    );
    assert_eq!(
        page.viewport,
        Some(domain_rules::prompt_markup::AnnotationViewport {
            width: 1280,
            height: 800
        })
    );
    assert!(
        state.notes.is_empty(),
        "sending drains the tray exactly once"
    );
    assert!(!state.active, "sending exits annotation mode");
    assert!(
        state.take_page("page.html").is_none(),
        "a second send has no duplicate notes"
    );
}

#[test]
fn changed_files_tree_aligns_file_icons_with_folder_chevrons_and_draws_one_guide_per_ancestor() {
    use super::right_dock::{review_indent_guide_offsets, review_tree_indent};

    assert_eq!(review_tree_indent(0), 6.0);
    assert_eq!(review_tree_indent(2), 40.0);
    assert!(review_indent_guide_offsets(0).is_empty());
    // Each guide runs through the centre of an ancestor folder's 13px chevron.
    assert_eq!(review_indent_guide_offsets(3), vec![12.5, 29.5, 46.5]);
}

#[test]
fn stored_app_settings_carry_the_current_version_and_no_recovery_notice() {
    let settings = ::settings::AppSettings {
        version: 0,
        recovery_notice: Some("Settings were invalid".into()),
        ..::settings::AppSettings::default()
    };
    let stored: serde_json::Value =
        serde_json::from_slice(&super::controller::encode_settings(&settings).unwrap()).unwrap();
    assert_eq!(stored["version"], ::settings::migrations::CURRENT_VERSION);
    assert!(stored
        .get("recovery_notice")
        .is_none_or(serde_json::Value::is_null));
}

/// Text is drawn in grayscale on every platform once the shell starts.
#[gpui::test]
fn init_draws_text_in_grayscale(cx: &mut gpui::TestAppContext) {
    let clock = std::rc::Rc::new(super::host::ManualClock::new());
    cx.update(|cx| {
        assert_eq!(
            cx.text_rendering_mode(),
            gpui::TextRenderingMode::PlatformDefault,
            "a new app starts on the platform's default"
        );
        super::init(clock, ui_core::ThemeMode::Light, cx);
        assert_eq!(cx.text_rendering_mode(), gpui::TextRenderingMode::Grayscale);
    });
}

/// Every surface reads one session projection: a session in progress whose
/// executor has not attached reads as running in the status bands, the inbox,
/// the edge and its delegator's row; a run with a stop request puts the
/// composer in its stopping state, and the lists keep it running.
#[gpui::test]
fn every_surface_reads_one_session_projection(cx: &mut gpui::TestAppContext) {
    use super::test_host::{open_fixture_project, open_window};
    use crate::edge::model::Status;
    use crate::session_card::SessionCardStatus;
    use crate::session_grouping::SessionState;

    let clock = std::rc::Rc::new(super::host::ManualClock::new());
    let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
    let cx = &mut window_cx;
    let project = open_fixture_project(&shell, cx);
    cx.update(|_, cx| {
        shell.update(cx, |shell, cx| {
            let now = shell.utc_now();
            let mut lead =
                optimistic_new_task_row(TabId(Uuid::from_u128(1)), project, "Lead".into(), now);
            lead.status = backend_protocol::TaskStatus::Completed;
            let mut working =
                optimistic_new_task_row(TabId(Uuid::from_u128(2)), project, "Working".into(), now);
            working.status = backend_protocol::TaskStatus::InProgress;
            working.delegated_from_id = Some(lead.id);
            assert_eq!(working.active_session_id, None);
            shell.sessions.update(cx, |sessions, cx| {
                sessions.list_tasks(vec![lead.clone(), working.clone()], cx)
            });
            shell
                .draft_ui_state
                .insert(crate::session_grouping::STORAGE_KEY.into(), "status".into());

            let agree = |shell: &super::ChroShell, activity: SessionActivity, cx: &gpui::App| {
                assert_eq!(shell.session_activity(&working, cx), activity);
                let band = shell
                    .sidebar_session_groups(cx)
                    .into_iter()
                    .find(|group| group.tasks.iter().any(|task| task.id == working.id))
                    .map(|group| group.key);
                assert_eq!(band.as_deref(), Some("status:running"));
                let inbox = shell.inbox_sessions(crate::inbox::SessionOrder::Pager, cx);
                assert_eq!(
                    inbox
                        .iter()
                        .find(|session| session.id == working.id)
                        .map(|session| session.state),
                    Some(SessionCardStatus::Running)
                );
                let dot = shell
                    .edge_dots(cx)
                    .into_iter()
                    .find(|dot| dot.id == working.id.to_string())
                    .map(|dot| dot.status);
                assert_eq!(dot, Some(Status::Running));
                let rows = crate::session_rows::build_session_rows(
                    &[lead.clone(), working.clone()],
                    &crate::session_rows::SessionRowsOptions {
                        nest: true,
                        collapsed: &HashSet::new(),
                        rank: crate::session_rows::SessionTreeRank::Root,
                        activity: &|task| shell.session_activity(task, cx),
                    },
                );
                assert_eq!(rows[0].task.id, lead.id);
                assert_eq!(rows[0].nesting.shown_running_children, 1);
                assert_eq!(
                    crate::session_grouping::session_state_of(activity),
                    SessionState::Running
                );
            };
            agree(shell, SessionActivity::Running, cx);

            // The session's tab loads its runs: one is running, and a stop
            // was requested for it (here or by another client).
            shell.open_session(working.id, working.title.clone(), cx);
            let tab = shell
                .active_surface_tab()
                .map(|tab| tab.id)
                .expect("the session's tab");
            assert!(shell.tab_is_sending(tab, cx));
            assert!(!shell.tab_is_stopping(tab, cx));
            let mut stopping = run_fixture(5, backend_protocol::RunStatus::Running, 1);
            stopping.task_id = working.id;
            stopping.stop_requested_at = Some(now);
            let runs = crate::services::TaskRunsState {
                loading: false,
                window: backend_protocol::RunWindow::from_snapshot(vec![stopping], false),
            };
            shell.sessions.update(cx, |sessions, cx| {
                sessions.apply_feed(
                    crate::services::SessionFeedDelta {
                        task_runs: HashMap::from([(working.id, Some(runs))]),
                        ..Default::default()
                    },
                    cx,
                )
            });
            assert!(shell.tab_is_sending(tab, cx));
            assert!(shell.tab_is_stopping(tab, cx), "the run asked to stop");
            assert_eq!(
                shell.tab_session(tab, cx).cancel,
                crate::session_run_state::CancelAction::None
            );
            agree(shell, SessionActivity::Stopping, cx);
        })
    });
}

/// A window's shell owns its children; a child reaches its shell only
/// weakly, so closing the window releases the shell and all it owns.
mod lifetime {
    use std::rc::Rc;

    use super::super::test_host::{
        open_edge_window, open_fixture_project, open_window_with_surfaces,
    };
    use super::super::{ChroShell, ExecutionMenuView};

    /// Closes the window the way the host does and asserts nothing the shell
    /// owns still holds it. Building with GPUI_LEAK_DETECTION=1 lists every
    /// handle still alive.
    fn close_and_assert_released(shell: gpui::Entity<ChroShell>, cx: &mut gpui::VisualTestContext) {
        let released = shell.downgrade();
        drop(shell);
        cx.update(|window, cx| {
            released
                .update(cx, |shell: &mut ChroShell, cx| {
                    shell.prepare_window_close(window, cx)
                })
                .expect("the shell is alive until its window closes");
            window.remove_window();
        });
        cx.run_until_parked();
        released.assert_released();
    }

    /// Draws the window and lets its feed and drivers run: both wait on
    /// timers, so time moves on a little.
    fn draw(clock: &crate::shell::host::ManualClock, cx: &mut gpui::VisualTestContext) {
        for _ in 0..4 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            let tick = std::time::Duration::from_millis(20);
            clock.advance(tick);
            cx.executor().advance_clock(tick);
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn a_closed_window_releases_its_shell(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx, _host) = open_window_with_surfaces(clock.clone(), cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        draw(&clock, cx);

        // Children that keep callbacks into the shell: the Home composer and
        // its project picker, a file editor and a browser tab (the feedback
        // field exists from the start).
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                let home = shell
                    .active_surface_tab()
                    .map(|tab| tab.id)
                    .expect("the project's Home tab");
                shell.open_execution_menu(home, ExecutionMenuView::Project, window, cx);
            })
        });
        draw(&clock, cx);
        let scope = backend_protocol::WorkspaceScope::Project(project);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_workspace_file(scope, "notes.txt".into(), cx);
                for request in shell.api.drain_file_document_loads() {
                    shell.api.publish_file_document(
                        request,
                        Ok(backend_protocol::ProjectFile {
                            relative_path: "notes.txt".into(),
                            content: "draft".into(),
                            size: 5,
                            truncated: false,
                            modified_at: None,
                            revision: Some("disk-0".into()),
                        }),
                    );
                }
            })
        });
        draw(&clock, cx);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_browser_tab("about:blank".into(), cx)
            })
        });
        draw(&clock, cx);
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(
                !shell.file_editor_sessions.is_empty(),
                "a file editor opened"
            );
            assert!(!shell.browser_sessions.is_empty(), "a browser tab opened");
            assert!(!shell.branch_search_inputs.is_empty(), "the picker opened");
        });

        close_and_assert_released(shell, cx);
    }

    #[gpui::test]
    fn a_closed_edge_window_releases_its_shell(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_edge_window(clock.clone(), cx);
        let cx = &mut window_cx;
        cx.update(|window, cx| shell.update(cx, |shell, cx| shell.start_edge(window, cx)));
        draw(&clock, cx);

        close_and_assert_released(shell, cx);
    }
}
