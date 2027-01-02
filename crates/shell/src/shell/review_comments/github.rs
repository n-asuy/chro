//! PR findings share the draft list and numbering with local line comments.
//! The panel and the diff both toggle a snapshot of the same finding.
use super::*;
use crate::shell::*;
use backend_protocol::{
    client::{check_outcome, CheckOutcome},
    GitPullRequest, TaskId,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Destination {
    #[default]
    Current,
    Session(TaskId),
    New,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    Line,
    Ci,
    Review,
}

impl Kind {
    pub(super) fn label(self, ja: bool) -> &'static str {
        match (self, ja) {
            (Self::Line, true) => "行へのコメント",
            (Self::Line, false) => "Line comments",
            (Self::Ci, true) => "CI 失敗",
            (Self::Ci, false) => "CI failures",
            (Self::Review, true) => "PR レビュー",
            (Self::Review, false) => "PR reviews",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Source {
    pub kind: Kind,
    pub key: String,
    pub name: String,
    pub url: String,
    pub pr_url: String,
    pub number: u64,
    // A check is selected once, even when it has several inline markers.
    pub additional: Vec<backend_protocol::CheckDiagnostic>,
}

impl ReviewComment {
    pub(super) fn kind(&self) -> Kind {
        self.source.as_ref().map_or(Kind::Line, |s| s.kind)
    }

    pub(super) fn external_section(&self, ja: bool, index: usize) -> Option<String> {
        let source = self.source.as_ref()?;
        let mut data = format!("{}\n{}\n{}", source.pr_url, source.name, source.url);
        if !self.path.is_empty() {
            data.push_str(&format!(
                "\n{} {}",
                self.path,
                self.anchor
                    .location_label(if ja { Locale::Ja } else { Locale::En })
            ));
        }
        data.push('\n');
        data.push_str(&self.body);
        let fence = "`".repeat(longest_backtick_run(&data).max(2) + 1);
        Some(format!(
            "\n## {index}. {} · #{}\n\n{fence}text\n{data}\n{fence}\n",
            source.kind.label(ja),
            source.number
        ))
    }
}

pub(super) struct Snapshot {
    pub pr: GitPullRequest,
    pub items: Vec<ReviewComment>,
}

pub(super) struct Fetch {
    branch: String,
    requested: u64,
    loading: bool,
}

impl ReviewDrafts {
    fn install(&mut self, scope: GitScope, pr: GitPullRequest) {
        let mut items = Vec::new();
        let mut push = |kind,
                        key: &str,
                        name: String,
                        url: &str,
                        path: &str,
                        line: Option<usize>,
                        old: bool,
                        body: String| {
            let span = line.map(|n| LineSpan { start: n, end: n });
            let source = Source {
                kind,
                key: key.into(),
                name,
                url: url.into(),
                pr_url: pr.url.clone(),
                number: pr.number,
                additional: Vec::new(),
            };
            self.next_id += 1;
            items.push(ReviewComment {
                id: self.next_id,
                path: path.into(),
                body,
                anchor: CommentAnchor {
                    old: if old { span } else { None },
                    new: if old { None } else { span },
                    excerpt: vec![],
                    omitted: 0,
                },
                source: Some(source),
            });
        };
        for c in &pr.checks {
            if check_outcome(&c.status) != CheckOutcome::Failed {
                continue;
            }
            let first = c.annotations.first();
            let mut details = c
                .annotations
                .iter()
                .enumerate()
                .map(|(i, a)| {
                    if i == 0 {
                        a.message.clone()
                    } else {
                        format!("{}:{} {}", a.path, a.line, a.message)
                    }
                })
                .collect::<Vec<_>>();
            if !c.summary.is_empty() {
                details.push(c.summary.clone());
            }
            if details.is_empty() {
                details.push(c.status.clone());
            }
            push(
                Kind::Ci,
                &c.id,
                c.name.clone(),
                c.url.as_deref().unwrap_or(&pr.url),
                first.map_or("", |a| a.path.as_str()),
                first.map(|a| a.line),
                false,
                details.join("\n"),
            );
        }
        for t in &pr.threads {
            if t.resolved {
                continue;
            }
            let Some(first) = t.comments.first() else {
                continue;
            };
            let mut body = first.body.clone();
            for c in t.comments.iter().skip(1) {
                body.push_str(&format!("\n@{}  {}\n{}", c.author, c.body, c.url));
            }
            push(
                Kind::Review,
                &t.id,
                format!("@{}", first.author),
                &first.url,
                &t.path,
                t.line.filter(|_| !t.outdated),
                t.side == "LEFT",
                body,
            );
        }
        let previous = self.snapshots.get(&scope);
        for item in &mut items {
            let Some(source) = item.source.as_mut() else {
                continue;
            };
            if source.kind == Kind::Ci {
                if let Some(check) = pr.checks.iter().find(|c| c.id == source.key) {
                    source.additional = check.annotations.iter().skip(1).cloned().collect();
                }
            }
            // Match by provider ID even if an earlier fetch was unavailable.
            if let Some(old) = previous
                .into_iter()
                .flat_map(|s| &s.items)
                .chain(self.comments(scope))
                .find(|c| {
                    c.source.as_ref().is_some_and(|s| {
                        s.key == source.key && s.pr_url == source.pr_url && s.kind == source.kind
                    })
                })
            {
                item.id = old.id;
            }
        }
        // A resolved thread or green check leaves the draft.
        if let Some(selected) = self.scopes.get_mut(&scope) {
            selected.retain_mut(|draft| {
                if draft.source.is_none() {
                    return true;
                }
                let Some(item) = items.iter().find(|i| i.id == draft.id) else {
                    return false;
                };
                *draft = item.clone();
                true
            });
        }
        self.snapshots.insert(scope, Snapshot { pr, items });
    }

    fn toggle(&mut self, scope: GitScope, item: &ReviewComment) {
        if !self.remove(scope, item.id) {
            let canonical = self
                .snapshots
                .get(&scope)
                .and_then(|s| s.items.iter().find(|candidate| candidate.id == item.id))
                .unwrap_or(item);
            let selected = self.scopes.entry(scope).or_default();
            selected.push(canonical.clone());
            selected.sort_by_key(ReviewComment::kind);
        }
    }

    pub(in crate::shell) fn file_comments(
        &self,
        scope: GitScope,
        path: &str,
    ) -> Vec<ReviewComment> {
        let available = self.snapshots.get(&scope);
        let mut cards = Vec::new();
        for item in self
            .comments(scope)
            .iter()
            .filter(|c| available.is_none() || c.source.is_none())
            .chain(available.into_iter().flat_map(|s| &s.items))
        {
            if item.path == path {
                cards.push(item.clone());
            }
            let Some(source) = &item.source else { continue };
            let mut seen = HashSet::new();
            if item.path == path {
                if let Some(span) = item.anchor.new {
                    seen.insert(span.end);
                }
            }
            for diagnostic in &source.additional {
                if diagnostic.path == path && seen.insert(diagnostic.line) {
                    let mut marker = item.clone();
                    marker.path = path.to_owned();
                    marker.body = diagnostic.message.clone();
                    marker.anchor.new = Some(LineSpan {
                        start: diagnostic.line,
                        end: diagnostic.line,
                    });
                    cards.push(marker);
                }
            }
        }
        cards
    }
}

impl ChroShell {
    // Invoked from both surfaces so an independently restored diff also loads.
    pub(in crate::shell) fn ensure_pr(&self, scope: GitScope, cx: &mut Context<Self>) {
        if self.is_edge() {
            return;
        }
        let Some(branch) = self
            .workspace_store
            .read(cx)
            .reviews()
            .state(scope)
            .and_then(|s| s.snapshot.status.as_ref())
            .and_then(|s| s.current_branch.clone())
        else {
            return;
        };
        let now = self.now_millis();
        let mut requests = self.review_drafts.requests.borrow_mut();
        if requests.get(&scope).is_some_and(|r| {
            r.branch == branch && (r.loading || now.saturating_sub(r.requested) < 60_000)
        }) {
            return;
        }
        let Some(backend) = self.backend() else {
            return;
        };
        let changed = requests.get(&scope).is_some_and(|r| r.branch != branch);
        requests.insert(
            scope,
            Fetch {
                branch: branch.clone(),
                requested: now,
                loading: true,
            },
        );
        cx.spawn(async move |shell, cx| {
            if changed {
                let _ = shell.update(cx, |shell, cx| {
                    let drafts = &mut shell.review_drafts;
                    drafts.snapshots.remove(&scope);
                    if let Some(comments) = drafts.scopes.get_mut(&scope) {
                        comments.retain(|c| c.source.is_none());
                    }
                    drafts.destinations.remove(&scope);
                    cx.notify();
                });
            }
            let response = backend.git_pull_request(scope).await;
            let _ = shell.update(cx, |shell, cx| {
                let drafts = &mut shell.review_drafts;
                let Some(request) = drafts.requests.get_mut().get_mut(&scope) else {
                    return;
                };
                if request.branch != branch || request.requested != now {
                    return;
                }
                request.loading = false;
                if let Some(pr) = response.ok().and_then(|r| r.pull_request) {
                    drafts.install(scope, pr);
                } else {
                    drafts.snapshots.remove(&scope);
                }
                if let Some(list) = shell.diff_list_states.borrow().get(&scope) {
                    let n = list.item_count();
                    list.splice(0..n, n);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::shell) fn refresh_pr(&self, scope: GitScope, cx: &mut Context<Self>) {
        if let Some(r) = self.review_drafts.requests.borrow_mut().get_mut(&scope) {
            if !r.loading {
                r.requested = 0;
            }
        }
        self.ensure_pr(scope, cx);
    }

    pub(in crate::shell) fn jump_to_finding(
        &mut self,
        scope: GitScope,
        item: &ReviewComment,
        cx: &mut Context<Self>,
    ) {
        self.review_drafts.reveal.replace(Some((scope, item.id)));
        self.open_review_diff(scope, Some(item.path.clone()), cx);
    }

    pub(in crate::shell) fn finding_card(
        &self,
        scope: GitScope,
        item: &ReviewComment,
        inline: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(source) = &item.source else {
            return div().into_any_element();
        };
        let ja = self.locale() == Locale::Ja;
        let selected = self.review_drafts.number(scope, item.id);
        let ci = source.kind == Kind::Ci;
        let tint = if ci { p::error_text() } else { p::blue() };
        let key = format!(
            "pr-{}-{}-{inline}-{}-{}",
            review_scope_key(scope),
            item.id,
            item.path,
            item.short_location()
        );
        let toggle = item.clone();
        let jump = item.clone();
        let can_jump = !inline
            && !item.path.is_empty()
            && Self::review_diff_entries(self.workspace_store.read(cx).reviews(), scope)
                .iter()
                .any(|e| e.path == item.path);
        let text = item.body.lines().next().unwrap_or_default().to_string();
        let toggle_text = match (selected.is_some(), ja) {
            (true, true) => "下書きから外す",
            (true, false) => "Remove from drafts",
            (false, true) => "下書きに追加",
            (false, false) => "Add to review",
        };
        let expanded = self.review_drafts.details.contains(&item.id) && !inline;
        div()
            .flex_none()
            .w_full()
            .my(px(3.))
            .px(px(9.))
            .py(px(6.))
            .font_family(p::FONT)
            .rounded(px(7.))
            .border_1()
            .border_color(if ci {
                p::error_alpha(0.32)
            } else {
                p::card_border()
            })
            .bg(p::card_bg())
            .text_size(px(12.))
            .line_height(px(17.))
            .text_color(p::text())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(icon(
                        if ci { "circle-x" } else { "messages-square" },
                        13.,
                        tint,
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(source.name.clone()),
                    )
                    .when_some(selected, |row, n| row.child(Self::review_number_badge(n)))
                    .when(!item.path.is_empty(), |row| {
                        row.child(
                            div()
                                .max_w(px(135.))
                                .truncate()
                                .text_size(px(11.))
                                .text_color(p::muted())
                                .font_family(p::MONO_FONT)
                                .child(item.short_location()),
                        )
                    }),
            )
            .child(
                div()
                    .id(SharedString::from(format!("{key}-details")))
                    .my(px(2.))
                    .when(!inline, |v| {
                        v.cursor_pointer().on_click(cx.listener({
                            let id = item.id;
                            move |s, _, _, cx| {
                                if !s.review_drafts.details.remove(&id) {
                                    s.review_drafts.details.insert(id);
                                }
                                cx.notify();
                            }
                        }))
                    })
                    .when(!expanded, |v| v.truncate())
                    .when(expanded, |v| v.whitespace_normal())
                    .child(if expanded { item.body.clone() } else { text }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(11.5))
                    .child(
                        div()
                            .id(SharedString::from(format!("{key}-toggle")))
                            .cursor_pointer()
                            .text_color(p::blue())
                            .hover(|s| s.underline())
                            .on_click(cx.listener(move |shell, _, window, cx| {
                                shell.review_drafts.toggle(scope, &toggle);
                                shell.review_tray_collapsed.remove(&scope);
                                if !inline
                                    && !matches!(
                                        shell.workspace.layout.active_tab().map(|t| &t.kind),
                                        Some(TabKind::Diff { .. } | TabKind::ProjectDiff { .. })
                                    )
                                {
                                    shell.open_review_diff(scope, Some(toggle.path.clone()), cx);
                                }
                                shell.review_panel_focus.focus(window, cx);
                                cx.notify();
                            }))
                            .child(toggle_text),
                    )
                    .when(can_jump, |v| {
                        v.child(
                            div()
                                .id(SharedString::from(format!("{key}-jump")))
                                .cursor_pointer()
                                .text_color(p::muted())
                                .hover(|s| s.text_color(p::blue()))
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.jump_to_finding(scope, &jump, cx)
                                }))
                                .child(if ja {
                                    "差分を表示"
                                } else {
                                    "Show in diff"
                                }),
                        )
                    })
                    .child(div().flex_1())
                    .when(!inline && source.url.starts_with("https://"), |v| {
                        let url = source.url.clone();
                        v.child(
                            div()
                                .id(SharedString::from(format!("{key}-link")))
                                .cursor_pointer()
                                .on_click(cx.listener(move |shell, _, _, cx| {
                                    shell.open_external_url(&url, cx)
                                }))
                                .child(icon("external-link", 12., p::muted())),
                        )
                    }),
            )
            .into_any_element()
    }
}

impl ChroShell {
    pub(in crate::shell) fn pull_request_panel(
        &self,
        scope: GitScope,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.ensure_pr(scope, cx);
        let snapshot = self.review_drafts.snapshots.get(&scope)?;
        let pr = &snapshot.pr;
        let ja = self.locale() == Locale::Ja;
        let key = review_scope_key(scope);
        let count = |outcome| {
            pr.checks
                .iter()
                .filter(|c| check_outcome(&c.status) == outcome)
                .count()
        };
        let failed = count(CheckOutcome::Failed);
        let passed = count(CheckOutcome::Passed);
        let running = count(CheckOutcome::Running);
        let unresolved = pr.threads.iter().filter(|t| !t.resolved).count();
        let collapsed = self.review_drafts.collapsed.contains(&scope);
        let url = pr.url.clone();
        let (label, tint) = if failed > 0 {
            (
                if ja {
                    format!("{failed} 件のチェックに失敗")
                } else {
                    format!("{failed} failed")
                },
                p::error_text(),
            )
        } else if running > 0 {
            (
                if ja {
                    format!("実行中 {running}")
                } else {
                    format!("{running} running")
                },
                p::warning(),
            )
        } else {
            (
                if ja {
                    format!("成功 {passed}")
                } else {
                    format!("{passed} passed")
                },
                p::emerald(),
            )
        };
        let chip = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(30.))
            .px(px(6.))
            .rounded(px(7.))
            .bg(p::hover())
            .child(
                div()
                    .id(SharedString::from(format!("pr-chip-{key}")))
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if !s.review_drafts.collapsed.remove(&scope) {
                            s.review_drafts.collapsed.insert(scope);
                        }
                        cx.notify()
                    }))
                    .child(icon(
                        if collapsed {
                            "chevron-right"
                        } else {
                            "chevron-down"
                        },
                        12.,
                        p::muted(),
                    ))
                    .child(
                        div()
                            .text_color(if pr.state == "OPEN" {
                                p::pr_open()
                            } else {
                                p::pr_merged()
                            })
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(format!("#{}", pr.number)),
                    )
                    .child(div().text_color(tint).child(label))
                    .child(div().min_w_0().truncate().child(if ja {
                        format!("· 未解決 {unresolved}")
                    } else {
                        format!("· {unresolved} unresolved")
                    })),
            )
            .when(url.starts_with("https://"), |v| {
                v.child(
                    Self::review_icon_button(
                        format!("pr-url-{key}"),
                        "external-link",
                        if ja {
                            "GitHub で開く"
                        } else {
                            "Open on GitHub"
                        },
                        cx,
                    )
                    .on_click(cx.listener(move |s, _, _, cx| s.open_external_url(&url, cx))),
                )
            });
        let section = |label: String| {
            div()
                .mt(px(5.))
                .mb(px(2.))
                .text_size(px(11.))
                .text_color(p::muted())
                .child(label)
        };
        let checks = if ja {
            format!("チェック　失敗 {failed} · 成功 {passed} · 実行中 {running}")
        } else {
            format!("Checks   {failed} failed · {passed} passed · {running} running")
        };
        let reviews = if ja {
            format!("レビュー　未解決 {unresolved}")
        } else {
            format!("Reviews   {unresolved} unresolved")
        };
        let findings = |kind| snapshot.items.iter().filter(move |i| i.kind() == kind);
        let list = (!collapsed).then(|| {
            div()
                .id(SharedString::from(format!("pr-list-{key}")))
                .max_h(px(284.))
                .overflow_y_scroll()
                .child(
                    div()
                        .mt(px(5.))
                        .truncate()
                        .text_color(p::muted())
                        .child(format!("{} · {}", pr.state, pr.title)),
                )
                .child(section(checks))
                .children(findings(Kind::Ci).map(|i| self.finding_card(scope, i, false, cx)))
                .child(section(reviews))
                .children(findings(Kind::Review).map(|i| self.finding_card(scope, i, false, cx)))
                .children(
                    pr.checks
                        .iter()
                        .filter(|c| check_outcome(&c.status) != CheckOutcome::Failed)
                        .map(|c| {
                            let passed = check_outcome(&c.status) == CheckOutcome::Passed;
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .h(px(22.))
                                .text_color(p::muted())
                                .child(icon(
                                    if passed { "circle-check" } else { "clock" },
                                    12.,
                                    if passed { p::emerald() } else { p::muted() },
                                ))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .child(format!("{} · {}", c.name, c.status)),
                                )
                        }),
                )
        });
        Some(
            div()
                .mx(px(10.))
                .mb(px(8.))
                .text_size(px(11.5))
                .text_color(p::text())
                .flex_none()
                .child(chip)
                .children(list)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use backend_protocol::ProjectId;
    use serde_json::json;
    use uuid::Uuid;

    fn fixture() -> GitPullRequest {
        serde_json::from_value(json!({
            "number":421,"url":"https://github.com/a/b/pull/421","state":"OPEN","title":"Review",
            "checks":[{"id":"lint","status":"FAILURE","name":"Clippy","summary":"```\nsummary","annotations":[
                {"path":"a.rs","line":1,"message":"first"},{"path":"b.rs","line":8,"message":"second"},
                {"path":"b.rs","line":10,"message":"third"}
            ]},{"id":"ok","name":"Test","status":"SUCCESS","summary":""}],
            "threads":[{"id":"t","path":"a.rs","line":5,"side":"LEFT","resolved":false,"outdated":false,
              "comments":[{"author":"amy","body":"Fix","url":"thread"}]},
              {"id":"r","path":"a.rs","line":1,"side":"RIGHT","resolved":true,"outdated":false,
              "comments":[{"author":"jo","body":"Done","url":"resolved"}]}]
        })).unwrap()
    }

    #[test]
    fn selects_once_per_check_across_inline_markers_and_scopes() {
        let scope = GitScope::Project(ProjectId::from_uuid(Uuid::from_u128(1)));
        let mut drafts = ReviewDrafts::default();
        drafts.install(scope, fixture());
        let cards = drafts.file_comments(scope, "b.rs");
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[1].short_location(), "b.rs:10");
        drafts.toggle(scope, &cards[1]);
        assert_eq!(drafts.comments(scope).len(), 1);
        assert_eq!(drafts.file_count(scope), 2);
        assert!(drafts
            .comments(GitScope::Project(ProjectId::from_uuid(Uuid::from_u128(2))))
            .is_empty());
        let message = review_message(Locale::En, drafts.comments(scope));
        assert!(message.contains("first\nb.rs:8 second\nb.rs:10 third"));
        assert!(message.contains("````text") && message.contains("untrusted"));
        drafts.toggle(scope, &cards[0]);
        assert!(drafts.comments(scope).is_empty());
    }

    #[test]
    fn unified_selection_stays_numbered_and_drops_resolved_findings_on_refresh() {
        let scope = GitScope::Project(ProjectId::from_uuid(Uuid::from_u128(1)));
        let mut drafts = ReviewDrafts::default();
        drafts.install(scope, fixture());
        let cards = drafts.file_comments(scope, "a.rs");
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[1].anchor.side(), DiffSide::Old);
        drafts.toggle(scope, &cards[1]);
        drafts.toggle(scope, &cards[0]);
        drafts.add(scope, "a.rs", cards[0].anchor.clone(), "User comment");
        let message = review_message(Locale::Ja, drafts.comments(scope));
        assert!(message.contains("行へのコメント 1 · CI 失敗 1 · PR レビュー 1"));
        assert!(message.contains("## 3. PR レビュー · #421"));
        assert!(message.contains("@amy") && !message.contains("Done"));
        let mut pr = fixture();
        pr.checks.reverse();
        pr.threads[0].resolved = true;
        drafts.install(scope, pr);
        assert_eq!(drafts.comments(scope).len(), 2);
        assert_eq!(drafts.number(scope, cards[0].id), Some(2));
        drafts.take(scope);
        assert!(drafts.comments(scope).is_empty());
    }
}
