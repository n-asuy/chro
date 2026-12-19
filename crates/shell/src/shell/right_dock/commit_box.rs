//! The commit box under the Source Control toolbar: the message field, the
//! AI message button in its corner, and the Commit button under it.
//!
//! The field starts empty. The AI button only fills an empty field, so it
//! never replaces a draft, and a commit the repository refuses (a failing
//! hook, say) leaves the draft in place.

use super::*;

const GENERATE_LABEL: &str = "Generate commit message with AI";
const CANCEL_LABEL: &str = "Cancel commit message generation";
const GENERATING_TOOLTIP: &str = "Generating commit message. Click to stop.";
const STAGE_FIRST_TOOLTIP: &str = "Stage at least one file to generate a message";
const CLEAR_FIRST_TOOLTIP: &str = "Clear the message to regenerate";

/// The message's text area grows from this height to three lines, then
/// scrolls. The input owns the limit: its scroll view is what clips the text.
pub(in crate::shell) const MESSAGE_MIN_HEIGHT: f32 = 36.0;
pub(in crate::shell) const MESSAGE_MAX_HEIGHT: f32 = 60.0;

/// The repository state the commit box is drawn from.
pub(super) struct CommitBoxModel {
    pub scope: backend_protocol::GitScope,
    pub input: Entity<PromptInput>,
    pub staged_count: usize,
    pub busy: bool,
    pub has_conflicts: bool,
    pub committing: bool,
}

/// What the AI message button offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GenerateButton {
    /// A message is being generated; pressing stops it.
    Cancel,
    /// Pressing asks for a message.
    Ready,
    /// Nothing to press, with the reason when the user can act on it.
    Disabled(Option<&'static str>),
}

impl GenerateButton {
    fn label(self) -> &'static str {
        match self {
            Self::Cancel => CANCEL_LABEL,
            Self::Ready | Self::Disabled(_) => GENERATE_LABEL,
        }
    }

    fn tooltip(self) -> &'static str {
        match self {
            Self::Cancel => GENERATING_TOOLTIP,
            Self::Disabled(Some(reason)) => reason,
            Self::Ready | Self::Disabled(None) => GENERATE_LABEL,
        }
    }

    fn enabled(self) -> bool {
        !matches!(self, Self::Disabled(_))
    }
}

fn generate_button(
    generating: bool,
    staged_count: usize,
    message: &str,
    busy: bool,
    has_conflicts: bool,
) -> GenerateButton {
    if generating {
        GenerateButton::Cancel
    } else if busy || has_conflicts {
        GenerateButton::Disabled(None)
    } else if staged_count == 0 {
        GenerateButton::Disabled(Some(STAGE_FIRST_TOOLTIP))
    } else if !message.trim().is_empty() {
        GenerateButton::Disabled(Some(CLEAR_FIRST_TOOLTIP))
    } else {
        GenerateButton::Ready
    }
}

fn can_commit(staged_count: usize, message: &str, busy: bool, generating: bool) -> bool {
    staged_count > 0 && !message.trim().is_empty() && !busy && !generating
}

impl ChroShell {
    fn commit_message_generating(&self, scope: backend_protocol::GitScope) -> bool {
        self.commit_message_generations.contains_key(&scope)
    }

    /// Commits the staged changes with `message`, when the Commit button
    /// would: the Commit button and the field's submit key both come here.
    pub(in crate::shell) fn commit_review_message(
        &mut self,
        scope: backend_protocol::GitScope,
        message: String,
        cx: &mut Context<Self>,
    ) {
        let Some((staged_count, busy)) =
            self.workspace_store
                .read(cx)
                .reviews()
                .state(scope)
                .map(|review| {
                    (
                        review
                            .snapshot
                            .status
                            .as_ref()
                            .map_or(0, |status| status.status.staged.len()),
                        review.active_operation.is_some(),
                    )
                })
        else {
            return;
        };
        if can_commit(
            staged_count,
            &message,
            busy,
            self.commit_message_generating(scope),
        ) {
            self.request_review_action(scope, ReviewAction::Commit(message), cx);
        }
    }

    /// Asks the backend for a message describing the staged changes. It lands
    /// in the field only if the field is still empty when it arrives.
    fn generate_commit_message(
        &mut self,
        scope: backend_protocol::GitScope,
        cx: &mut Context<Self>,
    ) {
        if self.commit_message_generating(scope) {
            return;
        }
        let Some(backend) = self.backend() else {
            return;
        };
        let task = cx.spawn(async move |shell, cx| {
            let result = backend.git_generate_commit_message(scope).await;
            let _ = shell.update(cx, |shell, cx| {
                shell.commit_message_generations.remove(&scope);
                match result {
                    Ok(response) => {
                        if let Some(input) = shell.review_commit_inputs.get(&scope) {
                            input.update(cx, |input, cx| {
                                if input.content().trim().is_empty() {
                                    input.set_content(response.message.trim(), cx);
                                }
                            });
                        }
                    }
                    Err(error) => {
                        let locale = shell.locale();
                        let message = crate::git_error::resolve_git_error(
                            &error.into(),
                            locale.original_text(T::GitGenerateCommitMessageFailed),
                            locale,
                        );
                        shell.show_toast(message, true, cx);
                    }
                }
                cx.notify();
            });
        });
        self.commit_message_generations.insert(scope, task);
        cx.notify();
    }

    /// Stops the message request in flight; the field keeps what it holds.
    fn cancel_commit_message_generation(
        &mut self,
        scope: backend_protocol::GitScope,
        cx: &mut Context<Self>,
    ) {
        if self.commit_message_generations.remove(&scope).is_some() {
            cx.notify();
        }
    }

    pub(super) fn commit_box(
        &self,
        model: CommitBoxModel,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let CommitBoxModel {
            scope,
            input,
            staged_count,
            busy,
            has_conflicts,
            committing,
        } = model;
        let scope_key = review_scope_key(scope);
        let message = input.read(cx).content().to_string();
        let generating = self.commit_message_generating(scope);
        let generate = generate_button(generating, staged_count, &message, busy, has_conflicts);
        let commit_enabled = can_commit(staged_count, &message, busy, generating);

        let commit_input = input.clone();
        let field_node = {
            let focus_input = input.clone();
            let value_input = input.clone();
            super::super::accessibility::painted::PaintedNode::text_input(
                "Commit message",
                message.clone(),
                move |_shell, window, cx| focus_input.read(cx).focus_handle().focus(window, cx),
                move |_shell, value, _window, cx| {
                    value_input.update(cx, |input, cx| input.set_content(value, cx))
                },
            )
            .focused(input.read(cx).focus_handle().is_focused(window))
        };
        let field = self.accessible(
            format!("review-commit-message-{scope_key}"),
            field_node,
            input_chrome(&input, cx)
                .pl(px(8.0))
                .pr(px(30.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .bg(p::hover())
                .document_child(input),
        );

        let press_generate = move |shell: &mut ChroShell, cx: &mut Context<ChroShell>| {
            if generate == GenerateButton::Cancel {
                shell.cancel_commit_message_generation(scope, cx);
            } else {
                shell.generate_commit_message(scope, cx);
            }
        };
        let generate_id = format!("review-generate-commit-message-{scope_key}");
        let generate_button = self.accessible(
            generate_id.clone(),
            super::super::accessibility::painted::PaintedNode::button(
                generate.label(),
                move |shell, _window, cx| press_generate(shell, cx),
            )
            .state(crate::accessibility::NodeState {
                disabled: !generate.enabled(),
                busy: generating,
                ..Default::default()
            }),
            div()
                .id(SharedString::from(generate_id))
                .absolute()
                .top(px(5.0))
                .right(px(5.0))
                .size(px(22.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .tooltip_text(cx, generate.tooltip(), ui_core::MOTION.tooltip_dense_delay)
                .when(!generate.enabled(), |button| button.opacity(0.4))
                .when(generate.enabled(), |button| {
                    button
                        .cursor_pointer()
                        .hover(|style| style.bg(p::pressed()))
                        .on_click(cx.listener(move |shell, _event, _window, cx| {
                            cx.stop_propagation();
                            press_generate(shell, cx)
                        }))
                })
                .document_child(if generating {
                    // The spinner rings the stop glyph, as a stoppable request
                    // does elsewhere.
                    div()
                        .relative()
                        .size(px(16.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .document_child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .document_child(crate::icons::spinner(16.0, p::blue())),
                        )
                        .document_child(icon("square", 7.0, p::blue()))
                        .into_any_element()
                } else {
                    icon("sparkles", 14.0, p::icon_fg()).into_any_element()
                }),
        );

        let commit_id = format!("review-commit-{scope_key}");
        let commit_button = self.accessible(
            commit_id.clone(),
            super::super::accessibility::painted::PaintedNode::button("Commit", {
                let input = commit_input.clone();
                move |shell, _window, cx| {
                    let message = input.read(cx).content().to_string();
                    shell.commit_review_message(scope, message, cx)
                }
            })
            .state(crate::accessibility::NodeState {
                disabled: !commit_enabled,
                busy: committing,
                ..Default::default()
            }),
            div()
                .id(SharedString::from(commit_id))
                .mx(px(10.0))
                .mb(px(8.0))
                .h(px(28.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .rounded(px(6.0))
                .text_size(px(12.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .when(commit_enabled, |button| {
                    button
                        .bg(p::blue())
                        .text_color(p::primary_foreground())
                        .cursor_pointer()
                        .hover(|style| style.opacity(0.9))
                        .on_click(cx.listener(move |shell, _event, _window, cx| {
                            let message = commit_input.read(cx).content().to_string();
                            shell.commit_review_message(scope, message, cx)
                        }))
                })
                .when(!commit_enabled, |button| {
                    button
                        .bg(p::hover())
                        .text_color(p::muted())
                        .cursor_not_allowed()
                })
                .document_child({
                    let color = if commit_enabled {
                        p::primary_foreground()
                    } else {
                        p::muted()
                    };
                    if committing {
                        crate::icons::spinner(13.0, color)
                    } else {
                        icon("check", 13.0, color).into_any_element()
                    }
                })
                .document_child("Commit")
                .document_child(div().flex_1())
                .document_child(
                    div()
                        .text_size(px(10.5))
                        .opacity(0.7)
                        .document_child(secondary_shortcut("Enter")),
                ),
        );

        div()
            .flex()
            .flex_col()
            .document_child(
                div()
                    .relative()
                    .mx(px(10.0))
                    .mb(px(6.0))
                    .document_child(field)
                    .document_child(generate_button),
            )
            .document_child(commit_button)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_generate_button_never_overwrites_a_draft() {
        assert_eq!(
            generate_button(false, 1, "", false, false),
            GenerateButton::Ready
        );
        assert_eq!(
            generate_button(false, 0, "", false, false),
            GenerateButton::Disabled(Some(STAGE_FIRST_TOOLTIP))
        );
        assert_eq!(
            generate_button(false, 2, "fix: keep", false, false),
            GenerateButton::Disabled(Some(CLEAR_FIRST_TOOLTIP))
        );
        assert_eq!(
            generate_button(false, 1, "", true, false),
            GenerateButton::Disabled(None)
        );
        assert_eq!(
            generate_button(false, 1, "", false, true),
            GenerateButton::Disabled(None)
        );
        let generating = generate_button(true, 0, "draft", true, true);
        assert_eq!(generating, GenerateButton::Cancel);
        assert!(
            generating.enabled(),
            "a request in flight can always be stopped"
        );
        assert_eq!(generating.label(), CANCEL_LABEL);
        assert_eq!(generating.tooltip(), GENERATING_TOOLTIP);
    }

    #[test]
    fn a_commit_needs_staged_files_a_message_and_a_quiet_repository() {
        assert!(can_commit(1, "fix: greet", false, false));
        assert!(!can_commit(0, "fix: greet", false, false));
        assert!(!can_commit(1, "  \n", false, false));
        assert!(!can_commit(1, "fix: greet", true, false));
        assert!(!can_commit(1, "fix: greet", false, true));
    }
}

#[cfg(test)]
mod window_tests {
    use std::rc::Rc;

    use super::super::super::test_host::{
        open_fixture_project, open_window, open_window_holding_requests,
    };
    use super::*;
    use crate::accessibility::AccessibilityAction;
    use crate::shell::host::ManualClock;

    /// A published control: its label, value and whether it is disabled.
    #[derive(Debug)]
    struct Control {
        label: String,
        value: Option<String>,
        disabled: bool,
        bounds: accesskit::Rect,
    }

    fn controls(shell: &Entity<ChroShell>, cx: &mut gpui::VisualTestContext) -> Vec<Control> {
        cx.update(|window, cx| {
            let scale = f64::from(window.scale_factor());
            shell
                .read(cx)
                .accessibility_snapshot(window, cx)
                .update()
                .nodes
                .iter()
                .filter_map(|(_, node)| {
                    let bounds = node.bounds()?;
                    Some(Control {
                        label: node.label()?.to_owned(),
                        value: node.value().map(str::to_owned),
                        disabled: node.is_disabled(),
                        bounds: accesskit::Rect::new(
                            bounds.x0 / scale,
                            bounds.y0 / scale,
                            bounds.x1 / scale,
                            bounds.y1 / scale,
                        ),
                    })
                })
                .collect()
        })
    }

    fn control(
        shell: &Entity<ChroShell>,
        label: &str,
        cx: &mut gpui::VisualTestContext,
    ) -> Control {
        let mut all = controls(shell, cx);
        let labels = all.iter().map(|c| c.label.clone()).collect::<Vec<_>>();
        let index = all
            .iter()
            .position(|control| control.label == label)
            .unwrap_or_else(|| panic!("{label} is published: {labels:?}"));
        all.swap_remove(index)
    }

    fn message(shell: &Entity<ChroShell>, cx: &mut gpui::VisualTestContext) -> String {
        control(shell, "Commit message", cx)
            .value
            .unwrap_or_default()
    }

    fn settle(clock: &ManualClock, cx: &mut gpui::VisualTestContext) {
        for _ in 0..10 {
            let tick = std::time::Duration::from_millis(50);
            clock.advance(tick);
            cx.executor().advance_clock(tick);
            cx.run_until_parked();
        }
    }

    /// The repository holds `README.md`, staged when `staged`.
    fn snapshot(staged: bool) -> crate::review_state::ReviewSnapshot {
        let file = serde_json::json!([{"path": "README.md", "status": "modified"}]);
        let (staged, modified) = if staged {
            (file, serde_json::json!([]))
        } else {
            (serde_json::json!([]), file)
        };
        crate::review_state::ReviewSnapshot {
            status: Some(
                serde_json::from_value(serde_json::json!({
                    "status": {
                        "staged": staged,
                        "modified": modified,
                        "untracked": [],
                        "hasChanges": true,
                    },
                    "currentBranch": "main",
                    "commitsAhead": 0,
                    "commitsBehind": 0,
                }))
                .expect("a status"),
            ),
            ..Default::default()
        }
    }

    /// The repository's state arrives as the review driver delivers it.
    fn publish(
        shell: &Entity<ChroShell>,
        scope: backend_protocol::GitScope,
        snapshot: crate::review_state::ReviewSnapshot,
        clock: &ManualClock,
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.update(|_, cx| {
            shell.update(cx, |shell, _| {
                let generation = shell
                    .api
                    .request_review_refresh(scope, crate::review_state::RefreshTrigger::Background);
                shell.api.drain_review_refreshes();
                shell
                    .api
                    .publish_review_refresh(scope, generation, Ok(snapshot));
            })
        });
        settle(clock, cx);
    }

    fn open_source_control(
        shell: &Entity<ChroShell>,
        clock: &ManualClock,
        cx: &mut gpui::VisualTestContext,
    ) -> backend_protocol::GitScope {
        let project = open_fixture_project(shell, cx);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.workspace.chrome.right_dock.collapsed = false;
                shell.select_right_panel(RightDockPanel::SourceControl, window, cx);
            })
        });
        cx.run_until_parked();
        let scope = backend_protocol::GitScope::Project(project);
        publish(shell, scope, snapshot(true), clock, cx);
        scope
    }

    fn act(
        shell: &Entity<ChroShell>,
        key: String,
        action: accesskit::Action,
        value: Option<&str>,
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.perform_accessibility_action(
                    AccessibilityAction {
                        control: super::super::super::accessibility::painted::control(&key),
                        action,
                        value: value.map(str::to_owned),
                    },
                    window,
                    cx,
                )
            })
        });
    }

    fn type_message(
        shell: &Entity<ChroShell>,
        scope: backend_protocol::GitScope,
        text: &str,
        clock: &ManualClock,
        cx: &mut gpui::VisualTestContext,
    ) {
        let key = format!("review-commit-message-{}", review_scope_key(scope));
        act(shell, key, accesskit::Action::SetValue, Some(text), cx);
        settle(clock, cx);
    }

    /// Presses Commit and takes the commit it queued off the queue, so the
    /// test decides how the repository answers.
    fn press_commit(
        shell: &Entity<ChroShell>,
        scope: backend_protocol::GitScope,
        cx: &mut gpui::VisualTestContext,
    ) -> Vec<String> {
        let key = format!("review-commit-{}", review_scope_key(scope));
        act(shell, key, accesskit::Action::Click, None, cx);
        cx.update(|_, cx| {
            shell
                .read(cx)
                .api
                .drain_review_actions()
                .into_iter()
                .filter_map(|pending| match pending.action {
                    ReviewAction::Commit(message) => Some(message),
                    _ => None,
                })
                .collect()
        })
    }

    fn finish_commit(
        shell: &Entity<ChroShell>,
        scope: backend_protocol::GitScope,
        result: Result<(), crate::git_error::GitError>,
        clock: &ManualClock,
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.update(|_, cx| {
            shell
                .read(cx)
                .api
                .publish_review_action_result(scope, ReviewOperation::Commit, result)
        });
        settle(clock, cx);
    }

    #[gpui::test]
    fn the_message_starts_empty_and_survives_a_refused_commit(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        let scope = open_source_control(&shell, &clock, cx);

        assert_eq!(
            message(&shell, cx),
            "",
            "no message is filled in for the user"
        );
        let field = control(&shell, "Commit message", cx).bounds;
        let commit = control(&shell, "Commit", cx);
        assert!(commit.disabled, "an empty message cannot be committed");
        assert!(
            commit.bounds.y0 >= field.y1,
            "Commit sits under the field: {:?} {field:?}",
            commit.bounds
        );
        assert!(
            commit.bounds.width() > 0.0 && commit.bounds.height() > 0.0,
            "Commit is painted: {:?}",
            commit.bounds
        );
        assert_eq!(
            controls(&shell, cx)
                .iter()
                .filter(|control| control.label == "Commit")
                .count(),
            1,
            "one control is named Commit"
        );

        type_message(&shell, scope, "Fix the greeting", &clock, cx);
        assert!(!control(&shell, "Commit", cx).disabled);
        assert_eq!(press_commit(&shell, scope, cx), ["Fix the greeting"]);
        // A pre-commit hook refuses it: the draft stays to be fixed.
        finish_commit(
            &shell,
            scope,
            Err(crate::git_error::GitError {
                failure: None,
                message: "pre-commit hook failed".into(),
            }),
            &clock,
            cx,
        );
        assert_eq!(message(&shell, cx), "Fix the greeting");

        assert_eq!(press_commit(&shell, scope, cx), ["Fix the greeting"]);
        finish_commit(&shell, scope, Ok(()), &clock, cx);
        assert_eq!(message(&shell, cx), "", "a landed commit empties the field");
    }

    #[gpui::test]
    fn a_long_message_scrolls_inside_the_field(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        let scope = open_source_control(&shell, &clock, cx);
        let key = format!("review-commit-message-{}", review_scope_key(scope));
        act(&shell, key, accesskit::Action::Focus, None, cx);
        let long = "Add the phone directory script and the review skills. ".repeat(12);
        type_message(&shell, scope, &long, &clock, cx);

        let field = control(&shell, "Commit message", cx).bounds;
        let commit = control(&shell, "Commit", cx).bounds;
        let text = cx.update(|_, cx| {
            shell.read(cx).review_commit_inputs[&scope]
                .read(cx)
                .viewport_bounds()
        });
        let text_bottom = f64::from(f32::from(text.bottom()));
        assert!(
            text_bottom <= field.y1 && text_bottom <= commit.y0,
            "the text stays inside its field, above Commit: text {text:?} field {field:?} commit {commit:?}"
        );
        let offset = cx.update(|_, cx| {
            shell.read(cx).review_commit_inputs[&scope]
                .read(cx)
                .scroll_offset()
        });
        assert!(
            offset.y < px(0.0),
            "the field scrolls to the caret at the end of the message: {offset:?}"
        );
    }

    #[gpui::test]
    fn commit_stays_off_without_staged_files(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        let scope = open_source_control(&shell, &clock, cx);
        publish(&shell, scope, snapshot(false), &clock, cx);
        type_message(&shell, scope, "Fix the greeting", &clock, cx);

        assert!(control(&shell, "Commit", cx).disabled);
        assert_eq!(press_commit(&shell, scope, cx), Vec::<String>::new());
    }

    #[gpui::test]
    fn the_ai_button_fills_only_an_empty_message_and_can_be_stopped(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(ManualClock::new());
        let (shell, mut window_cx, host) =
            open_window_holding_requests(clock.clone(), "/commit-message", cx);
        let cx = &mut window_cx;
        let scope = open_source_control(&shell, &clock, cx);
        let generate_key = format!("review-generate-commit-message-{}", review_scope_key(scope));

        // Nothing staged: nothing to describe.
        publish(&shell, scope, snapshot(false), &clock, cx);
        assert!(control(&shell, GENERATE_LABEL, cx).disabled);
        // Staged and empty: ready.
        publish(&shell, scope, snapshot(true), &clock, cx);
        assert!(!control(&shell, GENERATE_LABEL, cx).disabled);
        // A draft is never replaced.
        type_message(&shell, scope, "my draft", &clock, cx);
        assert!(control(&shell, GENERATE_LABEL, cx).disabled);
        type_message(&shell, scope, "", &clock, cx);
        assert!(!control(&shell, GENERATE_LABEL, cx).disabled);

        // Pressing asks the backend; while it works the button stops it.
        act(
            &shell,
            generate_key.clone(),
            accesskit::Action::Click,
            None,
            cx,
        );
        settle(&clock, cx);
        assert_eq!(host.held_requests().len(), 1);
        let cancel = control(&shell, CANCEL_LABEL, cx);
        assert!(!cancel.disabled);
        assert!(control(&shell, "Commit", cx).disabled);
        act(
            &shell,
            generate_key.clone(),
            accesskit::Action::Click,
            None,
            cx,
        );
        settle(&clock, cx);
        assert!(!control(&shell, GENERATE_LABEL, cx).disabled);
        // The stopped request's answer goes nowhere.
        host.answer_held_request(200, serde_json::json!({"message": "Stale message"}));
        settle(&clock, cx);
        assert_eq!(message(&shell, cx), "");

        // A request that finishes fills the empty field.
        act(&shell, generate_key, accesskit::Action::Click, None, cx);
        settle(&clock, cx);
        host.answer_held_request(200, serde_json::json!({"message": "Update the README\n"}));
        settle(&clock, cx);
        assert_eq!(message(&shell, cx), "Update the README");
        assert!(control(&shell, GENERATE_LABEL, cx).disabled);
        assert!(!control(&shell, "Commit", cx).disabled);
    }

    #[gpui::test]
    fn a_failed_generation_reports_and_leaves_the_field(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(ManualClock::new());
        let (shell, mut window_cx, host) =
            open_window_holding_requests(clock.clone(), "/commit-message", cx);
        let cx = &mut window_cx;
        let scope = open_source_control(&shell, &clock, cx);
        let generate_key = format!("review-generate-commit-message-{}", review_scope_key(scope));

        act(&shell, generate_key, accesskit::Action::Click, None, cx);
        settle(&clock, cx);
        host.answer_held_request(500, serde_json::json!({"error": "no agent"}));
        settle(&clock, cx);
        assert_eq!(message(&shell, cx), "");
        assert!(
            cx.update(|_, cx| shell
                .read(cx)
                .toast
                .as_ref()
                .is_some_and(|toast| toast.warning)),
            "the failure is reported"
        );
        assert!(!control(&shell, GENERATE_LABEL, cx).disabled);
    }
}
