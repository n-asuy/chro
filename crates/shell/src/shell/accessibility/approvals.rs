//! Native approval prompts and their action routing.
use super::*;

impl ChroShell {
    pub(in crate::shell) fn append_approvals_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        tab_id: TabId,
        bounds: crate::accessibility::LogicalRect,
        window: &Window,
        cx: &App,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::{Action, Role};
        for prompt in self.approvals_for_tab(tab_id) {
            let id = prompt.approval_id().to_owned();
            let key = format!("approval:{id}");
            let rect_for = |control: &str| {
                self.session_state
                    .approval_control_geometries
                    .get(control)
                    .map(|rect| {
                        LogicalRect::new(
                            f64::from(rect.left),
                            f64::from(rect.top),
                            f64::from(rect.width),
                            f64::from(rect.height),
                        )
                    })
                    .unwrap_or(bounds)
            };
            let bounds = rect_for(&key);
            let disabled = self.session_state.approval_submitting.contains(&id);
            let group = tree.add_container(
                parent,
                &key,
                Role::Group,
                self.locale().text(M::ApprovalRequired),
                bounds,
            );
            match prompt {
                ApprovalPrompt::Questions { questions, .. } => {
                    let Some(flow) = self.session_state.approval_flows.get(&id) else {
                        continue;
                    };
                    let Some(question) = questions.get(flow.index) else {
                        continue;
                    };
                    let answer = flow.answers.get(&flow.index).cloned().unwrap_or_default();
                    tree.add(
                        group,
                        format!("{key}:prompt"),
                        Role::Label,
                        &question.question,
                        None,
                        bounds,
                        NodeState::default(),
                        &[],
                        None,
                    );
                    for (row, option) in question.options.iter().enumerate() {
                        let rect = self
                            .session_state
                            .approval_row_geometries
                            .get(&(id.to_owned(), flow.index, row))
                            .map(|rect| {
                                LogicalRect::new(
                                    f64::from(rect.left),
                                    f64::from(rect.top),
                                    f64::from(rect.width),
                                    f64::from(rect.height),
                                )
                            })
                            .unwrap_or(bounds);
                        tree.add(
                            group,
                            format!("{key}:row:{row}"),
                            if question.multi_select {
                                Role::CheckBox
                            } else {
                                Role::RadioButton
                            },
                            &option.label,
                            (!option.description.is_empty()).then(|| option.description.clone()),
                            rect,
                            NodeState {
                                selected: answer.selected.contains(&option.label),
                                toggled: Some(answer.selected.contains(&option.label)),
                                disabled,
                                ..NodeState::default()
                            },
                            &[Action::Click, Action::Focus],
                            Some(format!("{key}:row:{row}")),
                        );
                    }
                    let other = self
                        .session_state
                        .approval_other_inputs
                        .get(&id)
                        .map(|input| input.read(cx).content().to_owned())
                        .unwrap_or_default();
                    tree.add_text_input(
                        group,
                        format!("{key}:other"),
                        self.text(T::QuestionOtherPlaceholder),
                        other,
                        true,
                        rect_for(&format!("{key}:other")),
                        format!("{key}:other"),
                        disabled,
                    );
                    if !question.multi_select && !answer.other.trim().is_empty() {
                        tree.add_button(
                            group,
                            format!("{key}:other-submit"),
                            self.text(T::QuestionFinish),
                            rect_for(&format!("{key}:other-submit")),
                            format!("{key}:other-submit"),
                            NodeState {
                                disabled,
                                ..NodeState::default()
                            },
                        );
                    }
                    if flow.index > 0 {
                        tree.add_button(
                            group,
                            format!("{key}:back"),
                            self.text(T::FeedbackComposeBack),
                            rect_for(&format!("{key}:back")),
                            format!("{key}:back"),
                            NodeState {
                                disabled,
                                ..NodeState::default()
                            },
                        );
                    }
                    tree.add_button(
                        group,
                        format!("{key}:skip"),
                        self.locale().text(M::OnboardingSkip),
                        rect_for(&format!("{key}:skip")),
                        format!("{key}:skip"),
                        NodeState {
                            disabled,
                            ..NodeState::default()
                        },
                    );
                    if question.multi_select {
                        tree.add_button(
                            group,
                            format!("{key}:continue"),
                            if flow.index + 1 == questions.len() {
                                self.text(T::QuestionFinish)
                            } else {
                                self.text(T::RecoveryContinue)
                            },
                            rect_for(&format!("{key}:continue")),
                            format!("{key}:continue"),
                            NodeState {
                                disabled: disabled
                                    || (answer.selected.is_empty()
                                        && answer.other.trim().is_empty()),
                                ..NodeState::default()
                            },
                        );
                    }
                }
                ApprovalPrompt::Mcp { prompt, .. } => {
                    tree.add(
                        group,
                        format!("{key}:prompt"),
                        Role::Label,
                        prompt.message,
                        None,
                        bounds,
                        NodeState::default(),
                        &[],
                        None,
                    );
                    for (row, decision) in prompt.options.into_iter().enumerate() {
                        tree.add(
                            group,
                            format!("{key}:row:{row}"),
                            Role::Button,
                            decision.label(self.locale()),
                            decision.hint(self.locale()).map(str::to_owned),
                            rect_for(&format!("{key}:row:{row}")),
                            NodeState {
                                disabled,
                                ..NodeState::default()
                            },
                            &[Action::Click, Action::Focus],
                            Some(format!("{key}:row:{row}")),
                        );
                    }
                }
                ApprovalPrompt::Guarded { request, .. } => {
                    tree.add(
                        group,
                        format!("{key}:prompt"),
                        Role::Label,
                        request.title(self.locale()),
                        Some(request.body().to_owned()),
                        bounds,
                        NodeState::default(),
                        &[],
                        None,
                    );
                    for (suffix, label) in
                        [("allow", T::McpApprovalAllow), ("deny", T::McpApprovalDeny)]
                    {
                        tree.add_button(
                            group,
                            format!("{key}:{suffix}"),
                            self.text(label),
                            bounds,
                            format!("{key}:{suffix}"),
                            NodeState {
                                disabled,
                                ..NodeState::default()
                            },
                        );
                    }
                }
            }
            let control = self.approval_focused_control(&id, window);
            let other_focused = self
                .session_state
                .approval_other_inputs
                .get(&id)
                .is_some_and(|input| input.read(cx).focus_handle().is_focused(window));
            if let Some(key) =
                crate::approval_ui::approval_native_focus(&id, control.as_deref(), other_focused)
            {
                tree.set_focus(&key);
            }
        }
    }

    pub(in crate::shell) fn perform_approval_accessibility_action(
        &mut self,
        event: &crate::accessibility::AccessibilityAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(control) = event.control.strip_prefix("approval:") else {
            return false;
        };
        let Some((id, action)) = control.split_once(':') else {
            return false;
        };
        let Some((_, prompt)) = self.approval_prompt_by_id(id) else {
            return true;
        };
        if self.session_state.approval_submitting.contains(id) {
            return true;
        }
        if event.action == accesskit::Action::Focus {
            if action == "other" {
                if let Some(input) = self.session_state.approval_other_inputs.get(id) {
                    input.read(cx).focus_handle().focus(window, cx);
                }
            } else {
                self.header_focus_handle(event.control.clone(), cx)
                    .focus(window, cx);
            }
            return true;
        }
        if action == "other" && event.action == accesskit::Action::SetValue {
            if let Some(value) = event.value.as_ref() {
                self.set_question_approval_other(id, value.clone(), cx);
                if let Some(input) = self.session_state.approval_other_inputs.get(id) {
                    input.update(cx, |input, cx| input.set_content(value.clone(), cx));
                }
            }
            return true;
        }
        if event.action != accesskit::Action::Click {
            return false;
        }
        match action {
            "back" => self.back_question_approval(id, cx),
            "skip" => self.skip_question_approval(id, cx),
            "continue" => self.continue_question_approval(id, cx),
            "other-submit" => self.submit_question_other(id, cx),
            "allow" => self.decide_guarded_approval(id, true, cx),
            "deny" => self.decide_guarded_approval(id, false, cx),
            _ => {
                let row = action
                    .strip_prefix("row:")
                    .and_then(|row| row.parse::<usize>().ok());
                match (prompt, row) {
                    (ApprovalPrompt::Questions { questions, .. }, Some(row)) => {
                        if let Some(option) = self
                            .session_state
                            .approval_flows
                            .get(id)
                            .and_then(|flow| questions.get(flow.index))
                            .and_then(|question| question.options.get(row))
                        {
                            self.select_question_approval_option(id, option.label.clone(), cx);
                        }
                    }
                    (ApprovalPrompt::Mcp { prompt, .. }, Some(row)) => {
                        if let Some(decision) = prompt.options.get(row) {
                            self.decide_mcp_approval(id, *decision, cx);
                        }
                    }
                    _ => {}
                }
            }
        }
        true
    }
}
