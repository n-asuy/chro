//! The branch row at the top of Source Control (working branch → target
//! chip, plus a one-line change summary) and the searchable picker that
//! switches the branch a run is compared against.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) struct ReviewTargetMenu {
    pub scope: backend_protocol::GitScope,
    pub active_index: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct TargetCandidate {
    pub name: String,
    pub is_remote: bool,
}

/// Branches the target can switch to, filtered by `query` and ordered local
/// before remote; within each group the current target first, then the
/// default branch, then the most recently committed.
///
/// The working branch is left out (a branch compared with itself shows
/// nothing), as are symbolic `*/HEAD` refs.
pub(in crate::shell) fn target_candidates(
    branches: &[backend_protocol::BranchInfo],
    working_branch: Option<&str>,
    target: Option<&str>,
    default_branch: Option<&str>,
    query: &str,
) -> Vec<TargetCandidate> {
    let query = query.trim().to_lowercase();
    let mut candidates = branches
        .iter()
        .filter(|branch| Some(branch.name.as_str()) != working_branch)
        .filter(|branch| !branch.name.ends_with("/HEAD"))
        .filter(|branch| query.is_empty() || branch.name.to_lowercase().contains(&query))
        .collect::<Vec<_>>();
    candidates.sort_by_key(|branch| {
        (
            branch.is_remote,
            Some(branch.name.as_str()) != target,
            Some(branch.name.as_str()) != default_branch,
            std::cmp::Reverse(branch.last_commit_timestamp),
            branch.name.clone(),
        )
    });
    candidates
        .into_iter()
        .map(|branch| TargetCandidate {
            name: branch.name.clone(),
            is_remote: branch.is_remote,
        })
        .collect()
}

/// What the branch row shows for one review scope.
pub(in crate::shell) struct BranchRowModel {
    pub scope: backend_protocol::GitScope,
    pub branch: String,
    /// Shown only when the panel compares against the target.
    pub target: Option<String>,
    /// The target can be changed (run scopes, nothing else in flight).
    pub can_change_target: bool,
    pub additions: usize,
    pub deletions: usize,
    pub files: usize,
    pub behind: usize,
}

const TARGET_CHIP_MAX_WIDTH: f32 = 160.0;

impl ChroShell {
    fn review_target_candidates(
        &self,
        scope: backend_protocol::GitScope,
        cx: &App,
    ) -> Vec<TargetCandidate> {
        let Some(review) = self.workspace_store.read(cx).reviews().state(scope) else {
            return Vec::new();
        };
        let snapshot = &review.snapshot;
        target_candidates(
            &snapshot.branches,
            snapshot
                .status
                .as_ref()
                .and_then(|status| status.current_branch.as_deref()),
            snapshot.base_branch.as_deref(),
            snapshot.default_branch.as_deref(),
            &self.review_target_query,
        )
    }

    pub(in crate::shell) fn toggle_review_target_menu(
        &mut self,
        scope: backend_protocol::GitScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .review_target_menu
            .is_some_and(|menu| menu.scope == scope)
        {
            self.close_review_target_menu(cx);
            return;
        }
        let input =
            crate::input_chrome::build_text_input(cx, self.text(T::ReviewTargetSearchPlaceholder));
        let change_shell = cx.weak_entity();
        let submit_shell = cx.weak_entity();
        input.update(cx, |input, _cx| {
            input.set_on_change(move |query, _window, cx| {
                let query = query.to_string();
                let _ = change_shell.update(cx, |shell, cx| {
                    shell.review_target_query = query;
                    if let Some(menu) = shell.review_target_menu.as_mut() {
                        menu.active_index = 0;
                    }
                    cx.notify();
                });
            });
            input.set_on_submit(move |_query, _window, cx| {
                let _ = submit_shell.update(cx, |shell, cx| shell.select_active_review_target(cx));
            });
        });
        input.read(cx).focus_handle().focus(window, cx);
        // The chip's tooltip would sit on top of the search field.
        if self.tooltip.pressed() {
            self.notify_region(crate::shell::regions::Region::Tooltip, cx);
        }
        self.review_target_search = Some(input);
        self.review_target_query.clear();
        self.review_target_menu = Some(ReviewTargetMenu {
            scope,
            active_index: 0,
        });
        cx.notify();
    }

    pub(in crate::shell) fn close_review_target_menu(&mut self, cx: &mut Context<Self>) {
        if self.review_target_menu.take().is_some() {
            self.review_target_query.clear();
            cx.notify();
        }
    }

    fn select_review_target(
        &mut self,
        scope: backend_protocol::GitScope,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .workspace_store
            .read(cx)
            .reviews()
            .state(scope)
            .and_then(|review| review.snapshot.base_branch.clone());
        self.close_review_target_menu(cx);
        if current.as_deref() != Some(name.as_str()) {
            self.request_review_action(scope, ReviewAction::ChangeTarget(name), cx);
        }
    }

    fn select_active_review_target(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = self.review_target_menu else {
            return;
        };
        if let Some(candidate) = self
            .review_target_candidates(menu.scope, cx)
            .into_iter()
            .nth(menu.active_index)
        {
            self.select_review_target(menu.scope, candidate.name, cx);
        }
    }

    /// Escape and arrow keys while the picker is open. Enter arrives through
    /// the search field's submit handler.
    pub(in crate::shell) fn handle_review_target_key(
        &mut self,
        key: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(menu) = self.review_target_menu else {
            return false;
        };
        let count = self.review_target_candidates(menu.scope, cx).len();
        match key {
            "escape" => self.close_review_target_menu(cx),
            "up" | "arrowup" if count > 0 => {
                if let Some(menu) = self.review_target_menu.as_mut() {
                    menu.active_index = menu.active_index.checked_sub(1).unwrap_or(count - 1);
                }
                cx.notify();
            }
            "down" | "arrowdown" if count > 0 => {
                if let Some(menu) = self.review_target_menu.as_mut() {
                    menu.active_index = (menu.active_index + 1) % count;
                }
                cx.notify();
            }
            _ => return false,
        }
        true
    }

    pub(in crate::shell) fn review_branch_row(
        &self,
        model: BranchRowModel,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let scope = model.scope;
        let scope_key = review_scope_key(scope);
        let tooltip = match &model.target {
            Some(target) => format!("{} → {target}", model.branch),
            None => model.branch.clone(),
        };
        let menu_open = self
            .review_target_menu
            .is_some_and(|menu| menu.scope == scope);
        let chip = model.target.clone().map(|target| {
            let node = super::super::accessibility::painted::PaintedNode::button(
                format!("Target branch: {target}"),
                move |shell, window, cx| shell.toggle_review_target_menu(scope, window, cx),
            )
            .state(crate::accessibility::NodeState {
                disabled: !model.can_change_target,
                expanded: Some(menu_open),
                ..Default::default()
            });
            let chip = div()
                .id(SharedString::from(format!(
                    "review-target-chip-{scope_key}"
                )))
                .flex_none()
                .max_w(px(TARGET_CHIP_MAX_WIDTH))
                .h(px(26.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .pl(px(10.0))
                .pr(px(if model.can_change_target { 8.0 } else { 10.0 }))
                .rounded_full()
                // Translucent so it reads on the dock surface and on white alike.
                .bg(p::hover())
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(p::text())
                .when(menu_open, |chip| chip.bg(p::pressed()))
                .when(model.can_change_target, |chip| {
                    chip.cursor_pointer()
                        .hover(|style| style.bg(p::pressed()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |shell, _event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                // The open popover already closed on this press.
                                if std::mem::take(&mut shell.review_target_press_dismissed) {
                                    return;
                                }
                                shell.toggle_review_target_menu(scope, window, cx);
                            }),
                        )
                })
                .document_child(div().min_w_0().truncate().document_child(target))
                .when(model.can_change_target, |chip| {
                    chip.document_child(icon("chevron-down", 13.0, p::muted()))
                });
            self.accessible(format!("review-target-chip-{scope_key}"), node, chip)
        });
        let branch_node = super::super::accessibility::painted::PaintedNode::text(format!(
            "Branch: {}",
            model.branch
        ));
        let pill = div()
            .id(SharedString::from(format!(
                "review-branch-pill-{scope_key}"
            )))
            .h(px(32.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .pl(px(10.0))
            .pr(px(if chip.is_some() { 3.0 } else { 10.0 }))
            .rounded_full()
            .border_1()
            .border_color(p::card_border())
            .overflow_hidden()
            .text_size(px(12.5))
            // The open picker sits where the tooltip would.
            .when(!menu_open, |pill| {
                pill.tooltip_text(cx, tooltip, ui_core::MOTION.tooltip_delay)
            })
            .document_child(icon("git-branch", 14.0, p::muted()))
            .document_child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(p::tree_text())
                    .document_child(model.branch),
            )
            .when_some(chip, |pill, chip| {
                pill.document_child(icon("arrow-right", 13.0, p::quiet_text()))
                    .document_child(chip)
            });

        let separator = || {
            div()
                .flex_none()
                .size(px(3.0))
                .rounded_full()
                .bg(p::quiet_text())
        };
        let mut summary = Vec::<AnyElement>::new();
        if model.additions > 0 || model.deletions > 0 {
            summary.push(
                div()
                    .flex()
                    .gap(px(6.0))
                    .when(model.additions > 0, |counts| {
                        counts.child(
                            div()
                                .text_color(p::added())
                                .child(format!("+{}", model.additions)),
                        )
                    })
                    .when(model.deletions > 0, |counts| {
                        counts.child(
                            div()
                                .text_color(p::deleted())
                                .child(format!("−{}", model.deletions)),
                        )
                    })
                    .into_any_element(),
            );
        }
        if model.files > 0 {
            summary.push(
                div()
                    .child(if model.files == 1 {
                        self.text(T::ReviewChangedFileOne).to_owned()
                    } else {
                        self.text_with(
                            T::ReviewChangedFileCount,
                            &[("count", &model.files.to_string())],
                        )
                    })
                    .into_any_element(),
            );
        }
        if model.behind > 0 {
            summary.push(
                div()
                    .child(self.text_with(
                        T::ReviewCommitsBehind,
                        &[("count", &model.behind.to_string())],
                    ))
                    .into_any_element(),
            );
        }
        let summary_row = (!summary.is_empty()).then(|| {
            let count = summary.len();
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .pt(px(6.0))
                .px(px(4.0))
                .text_size(px(11.5))
                .text_color(p::muted())
                .children(summary.into_iter().enumerate().flat_map(|(index, part)| {
                    let mut parts = vec![part];
                    if index + 1 < count {
                        parts.push(separator().into_any_element());
                    }
                    parts
                }))
        });

        let popover = self.surfaces.render_overlay(
            format!("review-target-{scope_key}"),
            self.review_target_menu.filter(|menu| menu.scope == scope),
            POPUP_DURATION,
            |menu| self.review_target_popover(menu, cx),
        );

        div()
            .id(SharedString::from(format!("review-branch-row-{scope_key}")))
            .relative()
            .px(px(10.0))
            .pt(px(2.0))
            .pb(px(10.0))
            .document_child(self.accessible(
                format!("review-branch-pill-{scope_key}"),
                branch_node,
                pill,
            ))
            .children(summary_row)
            .children(popover)
            .into_any_element()
    }

    fn review_target_popover(&self, menu: ReviewTargetMenu, cx: &mut Context<Self>) -> AnyElement {
        let scope = menu.scope;
        let scope_key = review_scope_key(scope);
        let target = self
            .workspace_store
            .read(cx)
            .reviews()
            .state(scope)
            .and_then(|review| review.snapshot.base_branch.clone());
        let candidates = self.review_target_candidates(scope, cx);
        let local_count = candidates.iter().filter(|branch| !branch.is_remote).count();
        let section = |label: &'static str| {
            div()
                .px(px(8.0))
                .pt(px(10.0))
                .pb(px(4.0))
                .text_size(px(11.5))
                .text_color(p::muted())
                .document_child(label)
        };
        let mut list = Vec::<AnyElement>::new();
        for (index, candidate) in candidates.iter().enumerate() {
            if index == 0 && local_count > 0 {
                list.push(section(self.text(T::ReviewTargetLocalBranches)).into_any_element());
            }
            if index == local_count {
                list.push(section(self.text(T::ReviewTargetRemoteBranches)).into_any_element());
            }
            let name = candidate.name.clone();
            // A remote branch dims its remote prefix so the branch name reads first.
            let label: AnyElement = match candidate.name.split_once('/') {
                Some((remote, _)) if candidate.is_remote => {
                    let prefix_len = remote.len() + 1;
                    gpui::StyledText::new(candidate.name.clone())
                        .with_highlights([(
                            0..prefix_len,
                            gpui::HighlightStyle {
                                color: Some(p::muted().into()),
                                ..Default::default()
                            },
                        )])
                        .into_any_element()
                }
                _ => candidate.name.clone().into_any_element(),
            };
            let selected = target.as_deref() == Some(candidate.name.as_str());
            list.push(
                div()
                    .id(SharedString::from(format!(
                        "review-target-{scope_key}-{index}"
                    )))
                    .h(px(34.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .px(px(8.0))
                    .rounded(px(9.0))
                    .text_size(px(13.0))
                    .cursor_pointer()
                    .when(index == menu.active_index, |row| row.bg(p::hover()))
                    .hover(|style| style.bg(p::hover()))
                    .on_hover(cx.listener(move |shell, hovering: &bool, _window, cx| {
                        if *hovering {
                            if let Some(menu) = shell.review_target_menu.as_mut() {
                                if menu.active_index != index {
                                    menu.active_index = index;
                                    cx.notify();
                                }
                            }
                        }
                    }))
                    .on_click(cx.listener(move |shell, event: &ClickEvent, _window, cx| {
                        if event.standard_click() {
                            cx.stop_propagation();
                            shell.select_review_target(scope, name.clone(), cx);
                        }
                    }))
                    .document_child(icon("git-branch", 16.0, p::muted()))
                    .document_child(div().min_w_0().flex_1().truncate().child(label))
                    .when(selected, |row| {
                        row.document_child(icon("check", 15.0, p::text()))
                    })
                    .into_any_element(),
            );
        }
        let search = self
            .review_target_search
            .clone()
            .expect("an open target picker owns its search field");
        div()
            .id(SharedString::from(format!(
                "review-target-popover-{scope_key}"
            )))
            .absolute()
            .top(px(40.0))
            .left(px(10.0))
            .right(px(10.0))
            .flex()
            .flex_col()
            .overflow_hidden()
            .occlude()
            .rounded(px(16.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .shadow_md()
            // A press anywhere else closes the picker. When that press lands
            // on the chip, the chip must not reopen it within the same press.
            .on_mouse_down_out(cx.listener(|shell, event: &MouseDownEvent, _window, cx| {
                if event.button != MouseButton::Left || shell.review_target_menu.is_none() {
                    return;
                }
                shell.close_review_target_menu(cx);
                shell.review_target_press_dismissed = true;
                let entity = cx.weak_entity();
                cx.defer(move |cx| {
                    let _ =
                        entity.update(cx, |shell, _cx| shell.review_target_press_dismissed = false);
                });
            }))
            .document_child(
                crate::input_chrome::search_header(&search, cx)
                    .h(px(44.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(14.0))
                    .text_size(px(13.0))
                    .document_child(icon("search", 15.0, p::quiet_text()))
                    .document_child(div().min_w_0().flex_1().document_child(search)),
            )
            .document_child(div().flex_none().h(px(1.0)).bg(p::card_border()))
            .document_child(
                div()
                    .id(SharedString::from(format!(
                        "review-target-list-{scope_key}"
                    )))
                    .max_h(px(268.0))
                    .overflow_y_scroll()
                    .px(px(6.0))
                    .pb(px(6.0))
                    .when(list.is_empty(), |empty| {
                        empty.document_child(
                            div()
                                .px(px(8.0))
                                .pt(px(14.0))
                                .pb(px(10.0))
                                .text_size(px(12.5))
                                .text_color(p::muted())
                                .document_child(self.text(T::BranchSelectorEmpty)),
                        )
                    })
                    .children(list),
            )
            .popup_motion(PopupSide::Bottom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn branch(name: &str, is_remote: bool, last_commit: i64) -> backend_protocol::BranchInfo {
        backend_protocol::BranchInfo {
            name: name.into(),
            is_current: false,
            is_remote,
            last_commit_timestamp: Some(last_commit),
        }
    }

    fn names(candidates: &[TargetCandidate]) -> Vec<&str> {
        candidates
            .iter()
            .map(|branch| branch.name.as_str())
            .collect()
    }

    #[test]
    fn local_branches_come_first_with_target_then_default_then_recent() {
        let branches = [
            branch("origin/main", true, 50),
            branch("feature/old", false, 10),
            branch("main", false, 20),
            branch("develop", false, 40),
            branch("feature/new", false, 90),
            branch("origin/develop", true, 80),
        ];
        let candidates = target_candidates(&branches, None, Some("develop"), Some("main"), "");
        assert_eq!(
            names(&candidates),
            [
                "develop",
                "main",
                "feature/new",
                "feature/old",
                "origin/develop",
                "origin/main"
            ]
        );
        assert!(!candidates[0].is_remote);
        assert!(candidates[4].is_remote);
    }

    #[test]
    fn the_working_branch_and_symbolic_heads_are_not_candidates() {
        let branches = [
            branch("ch/4e90-task", false, 99),
            branch("main", false, 1),
            branch("origin/HEAD", true, 1),
            branch("origin/main", true, 1),
        ];
        let candidates = target_candidates(&branches, Some("ch/4e90-task"), Some("main"), None, "");
        assert_eq!(names(&candidates), ["main", "origin/main"]);
    }

    #[test]
    fn the_query_matches_anywhere_in_the_name_ignoring_case() {
        let branches = [
            branch("main", false, 1),
            branch("release/2026-12", false, 2),
            branch("origin/Release/2026-11", true, 3),
        ];
        let candidates = target_candidates(&branches, None, None, None, "  RELEASE ");
        assert_eq!(
            names(&candidates),
            ["release/2026-12", "origin/Release/2026-11"]
        );
        assert!(target_candidates(&branches, None, None, None, "nothing").is_empty());
    }
}
