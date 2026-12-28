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
        for prompt in self.approvals_for_tab(tab_id, cx) {
            let id = prompt.approval_id().to_owned();
            let key = format!("approval:{id}");
            let rect_for = |control: &str| {
                self.session_ui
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
            let disabled = self.session_ui.approval_submitting.contains(&id);
            let group = tree.add_container(
                parent,
                &key,
                Role::Group,
                self.locale().text(M::ApprovalRequired),
                bounds,
            );
            match prompt {
                ApprovalPrompt::Questions { questions, .. } => {
                    let Some(flow) = self.session_ui.approval_flows.get(&id) else {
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
                            .session_ui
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
                        .session_ui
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
                    if flow.index + 1 < questions.len() {
                        tree.add_button(
                            group,
                            format!("{key}:forward"),
                            self.question_action_label(flow.action(questions.len())),
                            rect_for(&format!("{key}:forward")),
                            format!("{key}:forward"),
                            NodeState {
                                disabled,
                                ..NodeState::default()
                            },
                        );
                    }
                    tree.add_button(
                        group,
                        format!("{key}:action"),
                        self.question_action_label(flow.action(questions.len())),
                        rect_for(&format!("{key}:action")),
                        format!("{key}:action"),
                        NodeState {
                            disabled,
                            ..NodeState::default()
                        },
                    );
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
                    let buttons: Vec<(&str, &str)> = match &request {
                        GuardedRequest::ExternalWrite(_) => {
                            let [decline, revise, approve] =
                                crate::approval_ui::ExternalWrite::decision_labels(self.locale());
                            vec![("allow", approve), ("revise", revise), ("deny", decline)]
                        }
                        _ => vec![
                            ("allow", self.text(T::McpApprovalAllow)),
                            ("deny", self.text(T::McpApprovalDeny)),
                        ],
                    };
                    for (suffix, label) in buttons {
                        tree.add_button(
                            group,
                            format!("{key}:{suffix}"),
                            label,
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
                .session_ui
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
        let Some((_, prompt)) = self.approval_prompt_by_id(id, cx) else {
            return true;
        };
        if self.session_ui.approval_submitting.contains(id) {
            return true;
        }
        if event.action == accesskit::Action::Focus {
            if action == "other" {
                if let Some(input) = self.session_ui.approval_other_inputs.get(id) {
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
                if let Some(input) = self.session_ui.approval_other_inputs.get(id) {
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
            "forward" | "action" => self.run_question_action(id, cx),
            "allow" => self.decide_guarded_approval(id, true, cx),
            "deny" => self.decide_guarded_approval(id, false, cx),
            "revise" => self.revise_external_write(id, window, cx),
            _ => {
                let row = action
                    .strip_prefix("row:")
                    .and_then(|row| row.parse::<usize>().ok());
                match (prompt, row) {
                    (ApprovalPrompt::Questions { questions, .. }, Some(row)) => {
                        if let Some(option) = self
                            .session_ui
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
