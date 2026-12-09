use editor_api::{EditorSurface, HostEvent};
use editor_view::native::NativeDocument;
use engine::Command;

#[test]
fn editing_keeps_frontmatter_in_one_document_and_one_undo_history() {
    let mut document = NativeDocument::new("---\ntitle: Note\n---\n\n日本語 😀\n");
    let body_start = document.body_start();
    assert_eq!(
        &document.surface.document_text()[body_start..],
        "\n日本語 😀\n"
    );
    document
        .surface
        .select_click_byte(body_start, Default::default(), 1);
    document
        .surface
        .handle_event(HostEvent::InsertChar("A".into()));
    assert_eq!(
        document.surface.document_text(),
        "---\ntitle: Note\n---\nA\n日本語 😀\n"
    );
    document
        .surface
        .handle_event(HostEvent::EngineCommand(Command::Undo));
    assert_eq!(
        document.surface.document_text(),
        "---\ntitle: Note\n---\n\n日本語 😀\n"
    );
}

#[test]
fn merged_disk_change_preserves_caret_and_is_undoable() {
    let mut document = NativeDocument::new("---\ntitle: Note\n---\n\nあいう\nlast\n");
    let byte = document.body_start() + "\nあい".len();
    document
        .surface
        .select_click_byte(byte, Default::default(), 1);
    assert!(document.reconcile("---\ntitle: Longer title\n---\n\nあいう\nlast\n"));
    assert_eq!(
        document.surface.cursor_byte(),
        document.body_start() + "\nあい".len()
    );
    assert!(!document.reconcile(&document.surface.document_text()));
    document
        .surface
        .handle_event(HostEvent::EngineCommand(Command::Undo));
    assert_eq!(
        document.surface.document_text(),
        "---\ntitle: Note\n---\n\nあいう\nlast\n"
    );
}

#[test]
fn ime_and_find_use_full_document_utf16_coordinates() {
    let mut document = NativeDocument::new("---\ntitle: Note\n---\n\n😀日本語\n");
    let start = document.surface.byte_to_utf16(document.body_start() + 1);
    document
        .surface
        .set_selection_utf16(start..start + 2, false);
    document.replace_and_mark_utf16(None, "にほん", Some(0..3));
    assert_eq!(
        document.surface.marked_range_utf16(),
        Some(start..start + 3)
    );
    document.replace_text_utf16(None, "日本");
    assert_eq!(
        document.surface.document_text(),
        "---\ntitle: Note\n---\n\n日本日本語\n"
    );
    document
        .surface
        .handle_event(HostEvent::EngineCommand(Command::Undo));
    assert_eq!(
        document.surface.document_text(),
        "---\ntitle: Note\n---\n\n😀日本語\n"
    );
}

#[test]
fn large_markdown_keeps_the_native_surface() {
    let source = "paragraph **bold** 日本語\n".repeat(30_000);
    let mut document = NativeDocument::new(&source);
    assert!(source.len() > editor_view::LARGE_TEXT_SAFE_MODE_BYTES as usize);
    document
        .surface
        .handle_event(HostEvent::InsertChar("x".into()));
    assert!(document.surface.document_text().starts_with('x'));
}

#[test]
fn native_durability_snapshot_does_not_create_a_second_undo_history() {
    let mut buffer = editor_view::TextBuffer::new("saved", Some("disk-1".into()));
    buffer.adopt_native_text("changed");
    assert!(buffer.is_dirty());
    assert!(!buffer.undo());
    assert_eq!(buffer.content(), "changed");
    buffer.adopt_native_text("saved");
    assert!(!buffer.is_dirty());
}

#[test]
fn markdown_shortcuts_keep_the_reference_key_bindings() {
    use editor_view::native::shortcut_command;
    assert_eq!(
        shortcut_command("l", true, false, false, false),
        Some(Command::ToggleList(engine::command::ListKind::Task))
    );
    assert_eq!(
        shortcut_command("h", true, false, false, true),
        Some(Command::Wrap {
            marker: "==".into()
        })
    );
    assert_eq!(
        shortcut_command("x", true, false, false, true),
        Some(Command::Wrap {
            marker: "~~".into()
        })
    );
    assert_eq!(
        shortcut_command("z", true, false, false, true),
        Some(Command::Redo)
    );
}

#[test]
fn formatting_a_word_keeps_the_caret_and_link_shortcut_targets_the_empty_url() {
    let mut document = NativeDocument::new("hello world");
    document.surface.select_click_byte(2, Default::default(), 1);
    document.dispatch(Command::Wrap {
        marker: "**".into(),
    });
    assert_eq!(document.surface.document_text(), "**hello** world");
    assert_eq!(document.surface.selection_byte(), None);
    assert_eq!(document.surface.cursor_byte(), 4);
    document.dispatch(Command::Undo);
    document.surface.select_visual_line_bytes(0..5, false);
    document.dispatch(document.link_edit());
    assert_eq!(document.surface.document_text(), "[hello]() world");
    assert_eq!(document.surface.cursor_byte(), 8);
}

#[test]
fn checklist_shortcut_cycles_plain_list_and_checked_task_without_losing_markers() {
    let mut document = NativeDocument::new("item\n");
    let task = || Command::ToggleList(engine::command::ListKind::Task);
    document.dispatch(task());
    assert_eq!(document.surface.document_text(), "- [ ] item\n");
    document.dispatch(task());
    assert_eq!(document.surface.document_text(), "- [x] item\n");
    document.dispatch(task());
    assert_eq!(document.surface.document_text(), "- [ ] item\n");
}

#[test]
fn soft_enter_aligns_list_content_and_keeps_quote_depth() {
    use editor_view::native::soft_break_prefix;
    assert_eq!(soft_break_prefix("- [ ] item", false), "      ");
    assert_eq!(soft_break_prefix("> - item", false), ">   ");
    assert_eq!(soft_break_prefix("  - literal code", true), "  ");
}

#[test]
fn checklist_shortcut_keeps_nested_quote_and_numbered_prefixes() {
    let mut document = NativeDocument::new("> 2. item\n");
    document.dispatch(Command::ToggleList(engine::command::ListKind::Task));
    assert_eq!(document.surface.document_text(), "> 2. [ ] item\n");
    document.dispatch(Command::ToggleList(engine::command::ListKind::Task));
    assert_eq!(document.surface.document_text(), "> 2. [x] item\n");
}

#[test]
fn cancelling_composition_restores_the_selected_surrogate_pair_without_an_undo_entry() {
    let mut document = NativeDocument::new("A😀B");
    document.surface.set_selection_utf16(1..3, false);
    document.replace_and_mark_utf16(None, "かな", None);
    document.replace_and_mark_utf16(None, "", None);
    assert_eq!(document.surface.document_text(), "A😀B");
    assert_eq!(document.surface.selection_utf16().0, 1..3);
    document.dispatch(Command::Undo);
    assert_eq!(document.surface.document_text(), "A😀B");
}

#[test]
fn consecutive_composition_commits_have_separate_undo_steps() {
    let mut document = NativeDocument::new("");
    document.replace_and_mark_utf16(None, "に", None);
    document.replace_text_utf16(None, "日");
    document.replace_and_mark_utf16(None, "ほん", None);
    document.replace_text_utf16(None, "本");
    assert_eq!(document.surface.document_text(), "日本");
    document.dispatch(Command::Undo);
    assert_eq!(document.surface.document_text(), "日");
    document.dispatch(Command::Undo);
    assert_eq!(document.surface.document_text(), "");
}

#[test]
fn echoing_unsaved_marked_text_does_not_commit_the_composition() {
    let mut document = NativeDocument::new("A😀B");
    document.surface.set_selection_utf16(1..3, false);
    document.replace_and_mark_utf16(None, "かな", None);
    let echo = document.surface.document_text();
    assert!(!document.reconcile(&echo));
    assert!(document.surface.is_composing());
    document.replace_text_utf16(None, "仮名");
    document.dispatch(Command::Undo);
    assert_eq!(document.surface.document_text(), "A😀B");
}

#[test]
fn visible_search_skips_properties_and_keeps_canonical_document_bytes() {
    let mut document = NativeDocument::new("---\ntitle: 日本\n---\n\n😀 日本語\n");
    assert_eq!(document.search("日本", true, Some(0), true), 1);
    let content = document.surface.document_text();
    let start = content.rfind("日本").unwrap();
    assert_eq!(
        document.surface.selection_byte(),
        Some(start..start + "日本".len())
    );
    assert_eq!(document.search("日本", false, Some(1), true), 2);
}

#[test]
fn native_find_can_navigate_beyond_one_thousand_matches() {
    let mut document = NativeDocument::new(&"match\n".repeat(2000));
    assert_eq!(document.search("match", false, Some(1999), true), 2000);
    assert_eq!(
        document.surface.selection_byte(),
        Some(1999 * 6..1999 * 6 + 5)
    );
}

#[test]
fn editor_typography_uses_the_measured_reference_line_boxes_in_both_themes() {
    use editor_view::native::editor_theme;
    use parser::LineKind;
    for dark in [false, true] {
        let theme = editor_theme(dark);
        let body = render_gpui::line_text_style_for_theme(LineKind::Plain, &theme);
        assert_eq!(body.font_weight.0, 500.0);
        assert_eq!(f32::from(body.min_height), 24.0);
        for (level, size, height, weight) in [(1, 30.0, 36.0, 700.0), (2, 24.0, 30.0, 600.0)] {
            let style = render_gpui::line_text_style_for_theme(LineKind::Heading(level), &theme);
            assert_eq!(f32::from(style.font_size), size);
            assert_eq!(f32::from(style.min_height), height);
            assert_eq!(style.font_weight.0, weight);
        }
    }
}

#[test]
fn table_commits_share_the_main_document_history_and_diff_base() {
    use editor_native::table_ui::TableEditor;
    use parser::table_ui::CellAddress;
    let original = "Before.\n\n| Key | Value |\n| --- | --- |\n| A | B |\n\nAfter.\n";
    let mut document = NativeDocument::new(original);
    document.surface.set_change_base(Some(original));
    let mut table = TableEditor::new(original.find('|').unwrap());
    table.activate(&mut document.surface, CellAddress::new(1, 0));
    table.cell.set_selection_utf16(0..1, false);
    table.cell.replace_text_utf16(None, "日本|語");
    let effects = table.commit(&mut document.surface);
    assert!(effects
        .iter()
        .any(|effect| matches!(effect, engine::Effect::DocumentChanged { .. })));
    assert!(document.surface.document_text().contains("日本\\|語"));
    assert!(!document.surface.line_change_kinds().is_empty());
    document.dispatch(Command::Undo);
    assert_eq!(document.surface.document_text(), original);
    assert!(document.surface.line_change_kinds().is_empty());
}

#[test]
fn derived_feature_snapshots_follow_the_canonical_native_document() {
    use editor_native::{code_syntax::SyntaxMode, features::EditorFeatures};
    let mut document = NativeDocument::new("# Title\n\n```ts\nconst value = 1\n```\n");
    let mut features = EditorFeatures::default();
    features
        .synchronize(&document.surface, SyntaxMode::Prose)
        .unwrap();
    document.surface.set_selection_utf16(0..0, false);
    document.dispatch(Command::InsertText("New.\n".into()));
    features
        .synchronize(&document.surface, SyntaxMode::Prose)
        .unwrap();
    assert_eq!(
        features.syntax().unwrap().source(),
        document.surface.document_text()
    );
}

#[test]
fn borrowed_frontmatter_boundary_matches_the_property_parser() {
    for source in [
        "body",
        "---\na: 1\n---\nbody",
        "---\r\na: 1\r\n---\r\nbody",
        "---\nbroken: [\n---\nbody",
        "---\nno closing",
        "---\n---",
    ] {
        let expected = source.len() - editor_view::FrontmatterDocument::parse(source).body.len();
        assert_eq!(
            editor_view::frontmatter_body_start(source),
            expected,
            "{source}"
        );
        assert_eq!(
            NativeDocument::new(source).body_start(),
            expected,
            "{source}"
        );
    }
}

#[test]
fn native_rope_snapshots_preserve_save_merge_and_undo_cleanliness() {
    let original = "alpha\nbeta\ngamma\n";
    let mut document = NativeDocument::new(original);
    let mut saved = editor_view::TextBuffer::new(original, None);
    document
        .surface
        .handle_event(HostEvent::EngineCommand(Command::InsertText(
            "mine\n".into(),
        )));
    saved.adopt_native_snapshot(document.surface.session.buffer.snapshot());
    assert!(saved.is_dirty());
    assert_eq!(
        saved.apply_external_change("alpha\nbeta\ngamma\ntheirs\n", None),
        editor_view::ExternalChange::Merged
    );
    assert_eq!(saved.content(), "mine\nalpha\nbeta\ngamma\ntheirs\n");
    document
        .surface
        .handle_event(HostEvent::EngineCommand(Command::Undo));
    let mut clean = editor_view::TextBuffer::new(original, None);
    clean.adopt_native_snapshot(document.surface.session.buffer.snapshot());
    assert!(!clean.is_dirty());
}
