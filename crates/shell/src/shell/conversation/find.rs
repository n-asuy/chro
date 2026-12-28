use super::*;

/// Case folding can expand a character; map matches back to source bytes.
pub(in crate::shell) fn text_match_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut folded = String::new();
    let mut mapping = Vec::new();
    for (start, character) in text.char_indices() {
        let lowered = character.to_lowercase().collect::<String>();
        mapping.extend(std::iter::repeat_n(
            start..start + character.len_utf8(),
            lowered.len(),
        ));
        folded.push_str(&lowered);
    }
    let mut ranges = folded
        .match_indices(&query)
        .filter_map(|(start, matched)| {
            Some(mapping.get(start)?.start..mapping.get(start + matched.len() - 1)?.end)
        })
        .collect::<Vec<_>>();
    ranges.dedup();
    ranges
}

pub(in crate::shell) fn block_visible_text(
    markdown: &ConversationMarkdownDocument,
    block: &ConversationMarkdownBlock,
) -> String {
    match block {
        ConversationMarkdownBlock::Paragraph(source)
        | ConversationMarkdownBlock::Footnote { source, .. }
        | ConversationMarkdownBlock::Heading { source, .. } => {
            conversation_inline_plain_text(source)
        }
        ConversationMarkdownBlock::Code { language, body } => {
            if language.eq_ignore_ascii_case("mermaid") {
                String::new()
            } else {
                body.clone()
            }
        }
        ConversationMarkdownBlock::List(indices)
        | ConversationMarkdownBlock::Quote(indices)
        | ConversationMarkdownBlock::Table(indices) => {
            let source = indices
                .iter()
                .filter_map(|i| markdown.document.lines.get(*i))
                .filter_map(|line| markdown.content.get(line.line_range.clone()))
                .collect::<Vec<_>>()
                .join("\n");
            conversation_markdown_plain_text(&source)
        }
        _ => String::new(),
    }
}

pub(in crate::shell) fn message_copy(entries: &[backend_protocol::DisplayEntry]) -> Vec<String> {
    entries
        .iter()
        .filter_map(|entry| {
            let entry = entry.normalized()?;
            match entry.entry_type {
                backend_protocol::NormalizedEntryType::UserMessage => Some(
                    parse_context_from_content(&entry.content)
                        .text
                        .trim()
                        .to_string(),
                ),
                backend_protocol::NormalizedEntryType::AssistantMessage => {
                    Some(conversation_markdown_plain_text(&entry.content))
                }
                _ => None,
            }
        })
        .filter(|text| !text.is_empty())
        .collect()
}

/// How a work section presents itself to find, mirroring its render.
#[derive(Clone, Copy)]
pub(in crate::shell) struct WorkSectionState {
    pub(in crate::shell) live: bool,
    pub(in crate::shell) awaiting_approval: bool,
    pub(in crate::shell) latest_plan: Option<usize>,
    pub(in crate::shell) settled: bool,
}

impl ChroShell {
    pub(in crate::shell) fn with_conversation_search_prefix(
        &self,
        tab_id: TabId,
        mut rows: Vec<String>,
        cx: &App,
    ) -> Vec<String> {
        let mut prefix = self
            .conversation_fork_origin_search_text(tab_id, cx)
            .into_iter()
            .collect::<Vec<_>>();
        if self.has_more_conversation_history(tab_id, cx) {
            prefix.push(self.text(T::LoadEarlierMessages).into());
        }
        if prefix.is_empty() {
            return rows;
        }
        let prefix = prefix.join("\n");
        if let Some(first) = rows.first_mut() {
            *first = format!("{prefix}\n{first}");
        } else {
            rows.push(prefix);
        }
        rows
    }

    pub(in crate::shell) fn conversation_search_rows(
        &self,
        tab_id: TabId,
        cx: &App,
    ) -> Vec<String> {
        let rows = self.rich_conversation_rows(
            &self.projected_conversation_entries(tab_id, cx),
            true,
            self.conversation_timeline(tab_id).as_ref(),
            cx,
        );
        let rows = rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                join_row_segments(&self.row_selectable_segments(
                    row,
                    plan::latest_in_row(&rows, i),
                    settled_work_section(&rows, i),
                    cx,
                ))
            })
            .collect();
        self.with_conversation_search_prefix(tab_id, rows, cx)
    }

    /// Clipboard projection for the session-wide Select All command.
    ///
    /// Virtual rows may not have painted yet. Copy prompts and answers from
    /// their model, including the materialized source above a fork boundary.
    pub(in crate::shell) fn conversation_selectable_text(&self, tab_id: TabId, cx: &App) -> String {
        let mut parts = Vec::new();
        if let Some(task_id) = self.task_id_for_tab(tab_id) {
            if let Some(edge) = self
                .sessions
                .read(cx)
                .task_context_refs()
                .get(&task_id)
                .and_then(|refs| conversation_fork_origin_state(refs))
                .filter(|edge| edge.source_task_id != task_id)
            {
                if edge.mode == "native" {
                    parts.extend(super::find::message_copy(
                        &self.conversation_fork_origin_native_entries(&edge, cx),
                    ));
                } else if let Some(exchange) = self
                    .sessions
                    .read(cx)
                    .task_last_messages()
                    .get(&edge.source_task_id)
                {
                    if let Some(user) = &exchange.user {
                        parts.push(parse_context_from_content(user).text);
                    }
                    if let Some(assistant) = &exchange.assistant {
                        parts.push(conversation_markdown_plain_text(assistant));
                    }
                }
            }
        }
        parts.extend(super::find::message_copy(
            &self.projected_conversation_entries(tab_id, cx),
        ));
        parts.join("\n\n")
    }

    /// The segments one row claims while it renders, in claim order. A
    /// settled turn's work section claims its whole body even while folded,
    /// so find reaches the work it hides and the match count stays the same
    /// once a jump unfolds it.
    pub(in crate::shell) fn row_selectable_segments(
        &self,
        row: &RichConversationRow,
        latest_plan: Option<usize>,
        settled: bool,
        cx: &App,
    ) -> Vec<(String, SegmentJoin)> {
        match &row.kind {
            RichConversationRowKind::User(entry) => {
                let Some(_) = entry.normalized() else {
                    return Vec::new();
                };
                new_line(display_entry_search_text(entry, self.locale()).trim())
            }
            RichConversationRowKind::AssistantBlock {
                markdown,
                block_index,
                ..
            } => block_index
                .and_then(|index| markdown.blocks.get(index))
                .map(|block| new_line(&super::find::block_visible_text(markdown, block)))
                .unwrap_or_default(),
            RichConversationRowKind::Entry { entry, .. } => self.entry_selectable_segments(entry),
            RichConversationRowKind::ThinkingSteps {
                key,
                entries,
                live,
                awaiting_approval,
                ..
            } => {
                let mut parts = self.work_section_selectable_segments(
                    key,
                    entries,
                    WorkSectionState {
                        live: *live,
                        awaiting_approval: *awaiting_approval,
                        latest_plan,
                        settled,
                    },
                    cx,
                );
                if *live {
                    let latest_step = match &row.kind {
                        RichConversationRowKind::ThinkingSteps { label, .. } => label.as_deref(),
                        _ => None,
                    };
                    let label = work_section_heading(
                        true,
                        self.work_section_expanded(key, *awaiting_approval, false),
                        latest_step,
                        self.work_section_elapsed(entries, cx),
                        self.locale(),
                    );
                    parts.splice(0..0, new_line(&label));
                }
                parts
            }
            // Run dividers and folds are chrome, not selectable text.
            RichConversationRowKind::AutomationRun(_) | RichConversationRowKind::TurnTime(_) => {
                Vec::new()
            }
        }
    }

    /// Mirrors [`Self::rich_entry`]: only the entry kinds that render text
    /// through a claiming path contribute anything.
    pub(in crate::shell) fn entry_selectable_segments(
        &self,
        entry: &backend_protocol::DisplayEntry,
    ) -> Vec<(String, SegmentJoin)> {
        use backend_protocol::NormalizedEntryType;
        let Some(normalized) = entry.normalized() else {
            return match entry.kind.as_ref() {
                backend_protocol::DisplayEntryKind::Stdout(text)
                | backend_protocol::DisplayEntryKind::Stderr(text) => {
                    new_line(&terminal_core::parse_ansi_text(text).text)
                }
                _ => Vec::new(),
            };
        };
        match &normalized.entry_type {
            NormalizedEntryType::UserMessage => {
                new_line(parse_context_from_content(&normalized.content).text.trim())
            }
            NormalizedEntryType::AssistantMessage => {
                new_line(conversation_markdown_plain_text(&normalized.content).trim())
            }
            NormalizedEntryType::ToolUse { .. } | NormalizedEntryType::Thinking => {
                self.activity_step_selectable_segments(entry, true)
            }
            NormalizedEntryType::SystemMessage
            | NormalizedEntryType::ErrorMessage { .. }
            | NormalizedEntryType::UserFeedback { .. } => new_line(
                conversation_markdown_plain_text(
                    &self.annotation_visible_text(&entry.key, &normalized.content),
                )
                .trim(),
            ),
            _ => Vec::new(),
        }
    }

    pub(in crate::shell) fn message_selection_scope(
        &self,
        eligible: bool,
    ) -> MessageSelectionScope<'_> {
        let cell = &self.conversation_views.select_all_message_scope;
        MessageSelectionScope {
            cell,
            previous: cell.replace(eligible),
        }
    }

    pub(in crate::shell) fn work_section_expanded(
        &self,
        key: &str,
        awaiting_approval: bool,
        pinned: bool,
    ) -> bool {
        let mut state = self.conversation_views.work_disclosure.borrow_mut();
        if pinned {
            state.pinned_open(key)
        } else {
            state.expanded(key, awaiting_approval)
        }
    }

    pub(in crate::shell) fn transcript_control_focus(
        &self,
        key: &str,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        self.conversation_views
            .thinking_focus_handles
            .borrow_mut()
            .entry(key.to_string())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    pub(in crate::shell) fn toggle_tool_detail(
        &mut self,
        key: &str,
        expanded: bool,
        cx: &mut Context<Self>,
    ) {
        let views = &mut self.conversation_views;
        if expanded {
            views.expanded_step_entries.remove(key);
            views.collapsed_step_entries.insert(key.to_string());
        } else {
            views.collapsed_step_entries.remove(key);
            views.expanded_step_entries.insert(key.to_string());
        }
        self.recompute_open_conversation_finds(cx);
        cx.notify();
    }

    /// Mirrors [`Self::rich_thinking_steps`] and [`Self::activity_blocks`].
    pub(in crate::shell) fn work_section_selectable_segments(
        &self,
        key: &str,
        entries: &[backend_protocol::DisplayEntry],
        state: WorkSectionState,
        cx: &App,
    ) -> Vec<(String, SegmentJoin)> {
        let WorkSectionState {
            live,
            awaiting_approval,
            latest_plan,
            settled,
        } = state;
        let locale = self.locale();
        let mut segments = Vec::new();
        // A running heading shimmers letter by letter and claims nothing.
        if !live {
            let label_text =
                work_section_summary(live, self.work_section_elapsed(entries, cx), locale);
            segments.extend(new_line(&label_text));
        }
        let expanded = settled
            || self.work_section_expanded(key, awaiting_approval, !live && latest_plan.is_some());
        if !expanded {
            if let Some(index) = latest_plan.filter(|_| !live) {
                segments.extend(self.activity_step_selectable_segments(&entries[index], false));
            }
            return segments;
        }
        for run in activity_runs(entries) {
            let group = &entries[run.start..run.end];
            if run.kind == ActivityRunKind::Browser {
                continue;
            }
            if run.kind == ActivityRunKind::Message {
                for entry in group {
                    segments.extend(self.entry_selectable_segments(entry));
                }
                continue;
            }
            if run.grouped() {
                let exploration = run.kind == ActivityRunKind::Exploration;
                let Some(summary) = activity_group_summary(group, live, locale) else {
                    continue;
                };
                let (first, second) = if exploration && locale == Locale::Ja {
                    (summary.detail, summary.verb)
                } else {
                    (summary.verb, summary.detail)
                };
                segments.extend(new_line(&first));
                segments.push((second, SegmentJoin::SameLine));
                if !self.activity_step_expanded(&run.key(key), !exploration) {
                    continue;
                }
            }
            for (index, entry) in group.iter().enumerate() {
                if latest_plan != Some(run.start + index) {
                    if let Some(items) = plan::todos(entry) {
                        segments.extend(new_line(plan::title(locale)));
                        segments.push((plan::summary(items, locale), SegmentJoin::SameLine));
                        if self.activity_step_expanded(&entry.key, false) {
                            segments.extend(new_line(plan::title(locale)));
                            for item in items {
                                segments.extend(new_line(&item.content));
                            }
                        }
                        continue;
                    }
                }
                segments.extend(self.activity_step_selectable_segments(entry, live));
            }
        }
        segments
    }

    /// Mirrors [`Self::rich_working_entry`] and [`Self::rich_tool_entry`].
    pub(in crate::shell) fn activity_step_selectable_segments(
        &self,
        display: &backend_protocol::DisplayEntry,
        live: bool,
    ) -> Vec<(String, SegmentJoin)> {
        let locale = self.locale();
        let Some(entry) = display.normalized() else {
            return Vec::new();
        };
        let (tool_name, action, status) = match &entry.entry_type {
            backend_protocol::NormalizedEntryType::Thinking => {
                let mut segments = new_line(locale.original_text(T::ThoughtLabel));
                segments.extend(new_line(
                    conversation_markdown_plain_text(&entry.content).trim(),
                ));
                return segments;
            }
            backend_protocol::NormalizedEntryType::ToolUse {
                tool_name,
                action_type,
                status,
            } => (tool_name, action_type, status),
            _ => return Vec::new(),
        };
        let status = &tool_status_in_turn(status, live);
        // The question tool renders as its own control, with no claimed text.
        if tool_name == "AskUserQuestion"
            && matches!(**action, backend_protocol::ActionType::Tool { .. })
        {
            return Vec::new();
        }
        if let backend_protocol::ActionType::TodoManagement { .. } = action.as_ref() {
            if self.activity_step_expanded(&format!("plan:{}", display.key), true) {
                return tool_detail_card_segments(action, "", locale);
            }
            return new_line(plan::title(locale));
        }
        if let backend_protocol::ActionType::PlanPresentation { plan } = action.as_ref() {
            let mut segments = new_line(locale.original_text(T::PlanLabel));
            if self.activity_step_expanded(&display.key, false) {
                segments.extend(new_line(&conversation_markdown_plain_text(plan)));
            }
            return segments;
        }
        let (summary, mut detail) = tool_action_summary(action, tool_name, locale);
        if matches!(**action, backend_protocol::ActionType::FileRead { .. })
            && detail.trim().is_empty()
        {
            detail = entry.content.trim().to_string();
        }
        let mut segments = new_line(&tool_action_label(action, tool_name, status, locale));
        segments.push((summary, SegmentJoin::SameLine));
        if show_tool_status(action, status) {
            segments.push((
                tool_status_presentation(status, locale).0.to_string(),
                SegmentJoin::SameLine,
            ));
        }
        if let Some(status_detail) = tool_status_detail(status, self.locale()) {
            segments.extend(new_line(&status_detail));
        }
        let expandable = !detail.trim().is_empty();
        if expandable
            && self.activity_step_expanded(&display.key, tool_should_default_expand(action, status))
        {
            segments.extend(tool_detail_card_segments(action, &detail, locale));
        }
        segments
    }

    pub(in crate::shell) fn recompute_conversation_find(&mut self, tab_id: TabId, cx: &App) {
        let Some(state) = self.conversation_views.find.get(&tab_id) else {
            return;
        };
        let query = state.query.clone();
        let rows = self.conversation_search_rows(tab_id, cx);
        let matches = conversation_find_matches(&rows, &query);
        let state = self
            .conversation_views
            .find
            .get_mut(&tab_id)
            .expect("find state remains mounted");
        state.matches = matches;
        state.active_index = state
            .active_index
            .min(state.matches.len().saturating_sub(1));
        if state.matches.is_empty() {
            state.active_index = 0;
            state.has_navigated = false;
        }
    }

    pub(in crate::shell) fn recompute_open_conversation_finds(&mut self, cx: &App) {
        let tabs = self
            .conversation_views
            .find
            .iter()
            .filter_map(|(tab_id, state)| state.open.then_some(*tab_id))
            .collect::<Vec<_>>();
        for tab_id in tabs {
            self.recompute_conversation_find(tab_id, cx);
        }
    }

    pub(in crate::shell) fn set_conversation_find_query(
        &mut self,
        tab_id: TabId,
        query: String,
        cx: &mut Context<Self>,
    ) {
        let state = self.conversation_views.find.entry(tab_id).or_default();
        state.query = query;
        state.active_index = 0;
        state.has_navigated = false;
        self.recompute_conversation_find(tab_id, cx);
        cx.notify();
    }

    pub(in crate::shell) fn open_conversation_find(
        &mut self,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_conversation_find_input(tab_id, cx);
        let query = {
            let state = self.conversation_views.find.entry(tab_id).or_default();
            state.open = true;
            state.query.clone()
        };
        self.recompute_conversation_find(tab_id, cx);
        if let Some(input) = self.conversation_views.find_inputs.get(&tab_id).cloned() {
            input.update(cx, |input, cx| {
                input.set_content(query, cx);
                input.select_all_content(cx);
            });
            input.read(cx).focus_handle().focus(window, cx);
        }
        cx.notify();
    }

    pub(in crate::shell) fn close_conversation_find(
        &mut self,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(state) = self.conversation_views.find.get_mut(&tab_id) {
            state.open = false;
        }
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub(in crate::shell) fn step_conversation_find(
        &mut self,
        tab_id: TabId,
        delta: isize,
        cx: &mut Context<Self>,
    ) {
        let row = {
            let Some(state) = self.conversation_views.find.get_mut(&tab_id) else {
                return;
            };
            let count = state.matches.len();
            if count == 0 {
                return;
            }
            state.active_index =
                next_conversation_find_index(state.active_index, count, state.has_navigated, delta);
            state.has_navigated = true;
            state.matches[state.active_index]
        };
        self.unfold_settled_work_section(tab_id, row, cx);
        self.position_conversation_row(tab_id, row, true, cx);
    }

    /// A match inside a settled turn's folded work opens that work, as a plan
    /// jump does, so the reader lands on the text instead of its heading.
    fn unfold_settled_work_section(&mut self, tab_id: TabId, row: usize, cx: &App) {
        let rows = self.rich_conversation_rows(
            &self.projected_conversation_entries(tab_id, cx),
            true,
            self.conversation_timeline(tab_id).as_ref(),
            cx,
        );
        if !settled_work_section(&rows, row) {
            return;
        }
        let RichConversationRowKind::ThinkingSteps { key, .. } = &rows[row].kind else {
            return;
        };
        let views = &mut self.conversation_views;
        if views
            .work_disclosure
            .borrow_mut()
            .set_pinned_open(key, true)
        {
            views.thinking_disclosure_transitions.remove(key);
        }
    }

    pub(in crate::shell) fn active_conversation_find_row(&self, tab_id: TabId) -> Option<usize> {
        let state = self.conversation_views.find.get(&tab_id)?;
        state
            .open
            .then(|| state.matches.get(state.active_index).copied())
            .flatten()
    }

    pub(in crate::shell) fn conversation_nav_items(
        &self,
        tab_id: TabId,
        cx: &App,
    ) -> std::sync::Arc<Vec<super::ConversationNavTurn>> {
        let entries = self.projected_conversation_entries(tab_id, cx);
        self.cached_rich_conversation_rows(tab_id, &entries, true, cx);
        self.conversation_views
            .row_projections
            .borrow()
            .get(&tab_id)
            .expect("the transcript projection was just populated")
            .nav_items()
    }

    pub(in crate::shell) fn navigate_conversation_row(
        &mut self,
        tab_id: TabId,
        row: usize,
        cx: &mut Context<Self>,
    ) {
        self.position_conversation_row(tab_id, row, false, cx);
    }

    pub(in crate::shell) fn position_conversation_row(
        &mut self,
        tab_id: TabId,
        row: usize,
        center: bool,
        cx: &mut Context<Self>,
    ) {
        self.end_latest_prompt_landing(tab_id);
        self.conversation_views.follow_bottom.insert(tab_id, false);
        let total = self.conversation_total_rows(tab_id, cx);
        let state = self.active_conversation_list_state(
            tab_id,
            total,
            self.conversation_anchor_active(tab_id, cx),
        );
        if total == 0 {
            return;
        }
        let row = row.min(total - 1);
        if let Some(view) = self
            .conversation_views
            .list_views
            .borrow()
            .get(&tab_id)
            .cloned()
        {
            view.update(cx, |view, _cx| {
                view.keyboard_motion = None;
                view.pending_keyboard.set(None);
                view.center_row.set(None);
                view.pending_navigation.set(None);
                view.anchor_following.set(false);
            });
        }
        let current = state.logical_scroll_top();
        state.splice(row..row + 1, 1);
        state.scroll_to(current);
        state.clone().measure_all();
        if center {
            // Paint the matched block before centering it. Measuring detached
            // virtual rows does not give them stable viewport layout bounds.
            state.scroll_to(ListOffset {
                item_ix: row,
                offset_in_item: Pixels::ZERO,
            });
        }
        if let Some(view) = self
            .conversation_views
            .list_views
            .borrow()
            .get(&tab_id)
            .cloned()
        {
            view.update(cx, |view, cx| {
                if center {
                    view.center_row.set(Some(row));
                } else {
                    view.pending_navigation.set(Some(row));
                }
                cx.notify();
            });
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_find_ranges_are_valid_source_boundaries() {
        assert_eq!(text_match_ranges("İ日本 i", "i"), vec![0..2, 9..10]);
        assert_eq!(text_match_ranges("FOO foo", "foo"), vec![0..3, 4..7]);
    }
}
