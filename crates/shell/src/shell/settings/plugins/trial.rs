use super::*;

pub(super) struct Trial {
    kind: ActionKind,
    path: Entity<TextInput>,
    command: Entity<TextInput>,
    added: Entity<TextInput>,
    origin: Entity<TextInput>,
    generation: u64,
    verdict: Option<PolicyVerdict>,
    running: bool,
    error: Option<String>,
}

impl Trial {
    pub(super) fn new(locale: Locale, cx: &mut Context<ChroShell>) -> Self {
        let t = |ja, en| localized(locale, ja, en);
        let mut field = |placeholder: &'static str| {
            let input = build_text_input(cx, placeholder);
            let shell = cx.weak_entity();
            input.update(cx, |input, _| {
                input.set_on_change(move |_, _, cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        if let Some(trial) = &mut shell.settings_state.plugins.trial {
                            trial.clear();
                        }
                        cx.notify();
                    });
                })
            });
            input
        };
        Self {
            kind: ActionKind::FileChange,
            path: field(t("対象パス", "Target path")),
            command: field(t("コマンド", "Command")),
            added: field(t("差分の抜粋", "Diff excerpt")),
            origin: field("chat"),
            generation: 0,
            verdict: None,
            running: false,
            error: None,
        }
    }
    pub(super) fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.running = false;
        self.verdict = None;
        self.error = None;
    }
    fn action(&self, cx: &App) -> PolicyAction {
        let origin = self.origin.read(cx).content().trim();
        let mut action =
            PolicyAction::new(self.kind, if origin.is_empty() { "chat" } else { origin });
        if self.kind != ActionKind::Command {
            action.path = self.path.read(cx).content().to_string();
            action.added = self.added.read(cx).content().to_string();
            if self.kind != ActionKind::FileChange {
                action.destination = action.path.clone();
                action.contents = action.added.clone();
            }
        }
        if self.kind != ActionKind::FileChange {
            action.command = self.command.read(cx).content().to_string();
        }
        action
    }
}

pub(super) fn verdict_badge(decision: Option<Decision>, locale: Locale) -> Div {
    let t = |ja, en| localized(locale, ja, en);
    let (label, color, bg) = match decision {
        Some(Decision::Deny) => (t("拒否", "Deny"), p::error_text(), p::error_bg()),
        Some(Decision::RequireApproval) => (
            t("承認必須", "Require approval"),
            approval_colors().0,
            approval_colors().1,
        ),
        Some(Decision::Allow) => (t("許可", "Allow"), p::added(), p::success_alpha(0.1)),
        None => (t("一致なし", "No match"), p::muted(), p::hover()),
    };
    div()
        .flex_none()
        .flex()
        .items_center()
        .h(px(20.))
        .px(px(7.))
        .rounded(px(5.))
        .text_size(px(11.5))
        .text_color(color)
        .bg(bg)
        .child(label)
}

fn result_rows(verdict: &PolicyVerdict) -> Vec<(&str, &str, Option<Decision>, &str)> {
    let mut rows = vec![];
    for trace in &verdict.trace {
        let hit = verdict.rule_matches.iter().find(|m| {
            trace.matched && m.plugin_id == trace.plugin_id && m.rule_id == trace.rule_id
        });
        rows.push((
            trace.plugin_id.as_str(),
            trace.rule_id.as_str(),
            hit.map(|m| m.decision),
            hit.map_or("", |m| m.reason.as_str()),
        ));
    }
    for hit in &verdict.rule_matches {
        if !verdict
            .trace
            .iter()
            .any(|tr| tr.matched && tr.plugin_id == hit.plugin_id && tr.rule_id == hit.rule_id)
        {
            rows.push((
                &hit.plugin_id,
                &hit.rule_id,
                Some(hit.decision),
                &hit.reason,
            ))
        }
    }
    rows
}

fn results(verdict: &PolicyVerdict, locale: Locale) -> Div {
    let t = |ja, en| localized(locale, ja, en);
    let row = || {
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .py(px(6.))
            .border_b_1()
            .border_color(p::card_border_alpha(0.6))
    };
    let mut table = div().child(
        row()
            .child(
                meta(t("ルール", "Rule"))
                    .w(px(340.))
                    .max_w(gpui::relative(0.5)),
            )
            .child(meta(t("判定", "Result")).w(px(136.)))
            .child(meta(t("理由", "Reason")).flex_1()),
    );
    for (plugin, rule, decision, reason) in result_rows(verdict) {
        table = table.child(
            row()
                .child(
                    div()
                        .w(px(340.))
                        .max_w(gpui::relative(0.5))
                        .min_w_0()
                        .font_family(p::MONO_FONT)
                        .text_size(px(11.5))
                        .child(format!("{plugin} / {rule}")),
                )
                .child(
                    div()
                        .w(px(136.))
                        .flex()
                        .child(verdict_badge(decision, locale)),
                )
                .child(meta(reason.to_string()).min_w_0().flex_1()),
        );
    }
    table.child(
        div()
            .mt(px(9.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(12.5))
            .child(t("結果", "Outcome"))
            .child(verdict_badge(verdict.decision, locale))
            .child(meta(if verdict.decision.is_some() {
                t("最も厳しい判定を優先します", "The strictest decision wins")
            } else {
                t(
                    "既存の承認設定を適用します",
                    "Existing approval settings apply",
                )
            })),
    )
}

impl ChroShell {
    fn run_trial(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = self.backend() else {
            return;
        };
        let Some(project_id) = self.plugin_project() else {
            return;
        };
        let panel = &mut self.settings_state.plugins;
        if panel.project != Some(project_id) || panel.busy {
            return;
        }
        let Some(trial) = &mut panel.trial else {
            return;
        };
        if trial.running {
            return;
        }
        trial.clear();
        trial.running = true;
        let id = (panel.generation, trial.generation);
        let request = TryPluginRules {
            project_id,
            action: trial.action(cx),
        };
        cx.spawn(async move |shell, cx| {
            let result = backend.try_plugin_rules(&request).await;
            let _ = shell.update(cx, |shell, cx| {
                let panel = &mut shell.settings_state.plugins;
                let Some(trial) = &mut panel.trial else {
                    return;
                };
                if id != (panel.generation, trial.generation) {
                    return;
                }
                trial.running = false;
                match result {
                    Ok(verdict) => trial.verdict = Some(verdict),
                    Err(e) => trial.error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn trial_panel(&self, trial: &Trial, cx: &mut Context<Self>) -> Div {
        use ActionKind::*;
        let t = |ja, en| localized(self.locale(), ja, en);
        let field = |input: &Entity<TextInput>| {
            input_chrome(input, cx)
                .min_w_0()
                .flex_1()
                .h(px(30.))
                .flex()
                .items_center()
                .px(px(10.))
                .rounded(px(7.))
                .border_1()
                .border_color(p::card_border())
                .bg(p::card_bg())
                .text_size(px(12.))
                .child(input.clone())
        };
        let row = || div().flex().items_center().gap(px(8.));
        let kinds = [
            (FileChange, t("ファイルの変更", "File change")),
            (Command, t("コマンド", "Command")),
            (Push, t("プッシュ", "Push")),
            (PrCreate, t("PR 作成", "Create PR")),
            (ExternalWrite, t("外部への書き込み", "External write")),
        ];
        let segments = div()
            .flex()
            .flex_wrap()
            .p(px(2.))
            .rounded(px(8.))
            .bg(p::pressed())
            .children(kinds.into_iter().map(|(kind, label)| {
                div()
                    .id(SharedString::from(format!("try-{kind:?}")))
                    .flex_grow(1.0)
                    .h(px(28.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .text_size(px(12.))
                    .text_color(p::muted())
                    .cursor_pointer()
                    .when(kind == trial.kind, |el| {
                        el.bg(p::card_bg()).text_color(p::text()).shadow_sm()
                    })
                    .on_click(cx.surface_listener(move |shell, _, _, cx| {
                        if let Some(trial) = &mut shell.settings_state.plugins.trial {
                            trial.kind = kind;
                            trial.clear();
                        }
                        cx.notify();
                    }))
                    .child(label)
            }));
        let mut card = settings_card()
            .border_color(p::card_border())
            .flex()
            .flex_col()
            .gap(px(9.))
            .px(px(16.))
            .pt(px(12.))
            .pb(px(10.))
            .child(
                row()
                    .child(segments)
                    .child(meta(t("操作元", "origin")))
                    .child(field(&trial.origin)),
            );
        if trial.kind != Command {
            card = card.child(
                row()
                    .child(meta(t("対象パス", "Path")).w(px(64.)))
                    .child(field(&trial.path)),
            );
        }
        let (label, input) = if trial.kind == Command {
            (t("コマンド", "Command"), &trial.command)
        } else {
            (t("追加する行", "Added line"), &trial.added)
        };
        if !matches!(trial.kind, Command | FileChange) {
            card = card.child(
                row()
                    .child(meta(t("コマンド", "Command")).w(px(64.)))
                    .child(field(&trial.command)),
            );
        }
        card = card.child(
            row()
                .child(meta(label).w(px(64.)))
                .child(field(input))
                .child(button(
                    "plugin-try",
                    if trial.running {
                        t("判定中…", "Trying…")
                    } else {
                        t("試す", "Try")
                    },
                    true,
                    cx.surface_listener(|shell, _, _, cx| shell.run_trial(cx)),
                )),
        );
        let examples = [
            (
                t("テーブルを削除", "Drop table"),
                "migrations/001.sql",
                "DROP TABLE sessions;",
            ),
            (
                t("列を追加", "Add column"),
                "migrations/002.sql",
                "ALTER TABLE sessions ADD COLUMN note TEXT;",
            ),
            (
                t("本番 DB をリセット", "Production reset"),
                "",
                "bun run db:reset --env prod",
            ),
        ];
        card = card
            .child(
                row().child(meta(t("例", "Examples"))).children(
                    examples
                        .into_iter()
                        .enumerate()
                        .map(|(i, (title, path, value))| {
                            div()
                                .id(("plugin-sample", i))
                                .flex()
                                .items_center()
                                .h(px(22.))
                                .px(px(8.))
                                .rounded(px(11.))
                                .border_1()
                                .border_color(p::card_border())
                                .bg(p::card_bg())
                                .text_size(px(11.5))
                                .cursor_pointer()
                                .hover(|s| s.bg(p::hover()))
                                .on_click(cx.surface_listener(move |shell, _, _, cx| {
                                    if let Some(trial) = &mut shell.settings_state.plugins.trial {
                                        trial.clear();
                                        let input = if path.is_empty() {
                                            trial.kind = Command;
                                            &trial.command
                                        } else {
                                            trial.kind = FileChange;
                                            trial.path.update(cx, |input, cx| {
                                                input.set_content(path.to_owned(), cx)
                                            });
                                            &trial.added
                                        };
                                        input.update(cx, |input, cx| {
                                            input.set_content(value.to_owned(), cx)
                                        });
                                        shell.run_trial(cx);
                                    }
                                }))
                                .child(title)
                        }),
                ),
            )
            .children(trial.verdict.as_ref().map(|v| results(v, self.locale())))
            .children(trial.error.clone().map(warning));
        section(
            t("承認ルールを試す", "Try rules"),
            t("操作は実行されません", "No action is performed"),
            None,
        )
        .child(card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui::test]
    fn switching_to_a_command_does_not_send_previous_file_inputs(cx: &mut gpui::TestAppContext) {
        let (shell, mut window) = crate::shell::test_host::open_window(
            Rc::new(crate::shell::host::ManualClock::new()),
            Default::default(),
            cx,
        );
        window.update(|_, cx| {
            shell.update(cx, |_, cx| {
                let mut trial = Trial::new(Locale::En, cx);
                trial
                    .path
                    .update(cx, |field, cx| field.set_content("src/main.rs", cx));
                trial
                    .added
                    .update(cx, |field, cx| field.set_content("diff", cx));
                trial
                    .command
                    .update(cx, |field, cx| field.set_content("check", cx));
                let file = trial.action(cx);
                assert_eq!(file.origin, "chat");
                assert_eq!(file.path, "src/main.rs");
                assert_eq!(file.added, "diff");
                assert!(file.command.is_empty());
                trial.kind = ActionKind::Command;
                trial
                    .origin
                    .update(cx, |field, cx| field.set_content("automation", cx));
                let command = trial.action(cx);
                assert_eq!(command.origin, "automation");
                assert_eq!(command.command, "check");
                assert!(command.path.is_empty() && command.added.is_empty());
                for kind in [
                    ActionKind::Push,
                    ActionKind::PrCreate,
                    ActionKind::ExternalWrite,
                ] {
                    trial.kind = kind;
                    let action = trial.action(cx);
                    assert_eq!(action.kind, kind);
                    assert_eq!(action.destination, "src/main.rs");
                }
            })
        });
    }

    #[test]
    fn trace_includes_misses_and_preserves_server_decision() {
        let verdict:PolicyVerdict=serde_json::from_value(serde_json::json!({
            "decision":"deny",
            "trace":[{"plugin_id":"repo.a","rule_id":"guard","matched":false},{"plugin_id":"repo.b","rule_id":"guard","matched":true}],
            "rule_matches":[{"plugin_id":"repo.b","rule_id":"guard","sha256":"hash","title":"Guard","version":"1","target":"x","reason":"blocked","decision":"deny"}]
        })).unwrap();
        assert_eq!(
            result_rows(&verdict),
            vec![
                ("repo.a", "guard", None, ""),
                ("repo.b", "guard", Some(Decision::Deny), "blocked")
            ]
        );
        assert!(result_rows(&PolicyVerdict::default()).is_empty());
    }
}
