use super::*;

fn parse(setting: &Setting, raw: &str) -> Option<Value> {
    if raw.trim().is_empty() {
        return (!setting.required).then_some(Value::Null);
    }
    match setting.kind {
        SettingType::String => Some(Value::String(raw.to_owned())),
        SettingType::Integer => raw.trim().parse::<i64>().ok().map(Value::from),
        SettingType::Boolean => raw.parse::<bool>().ok().map(Value::from),
        SettingType::Enum => setting
            .options
            .iter()
            .any(|o| o == raw)
            .then(|| Value::String(raw.to_owned())),
        SettingType::Secret => None,
    }
}

fn initial(view: &PluginView, s: &Setting) -> String {
    if s.kind == SettingType::Secret {
        return String::new();
    }
    match view.settings.get(&s.key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(v)) => v.clone(),
        Some(v) => v.to_string(),
    }
}

impl PluginDialog {
    fn change(&self, view: &PluginView, cx: &App) -> Result<Change, String> {
        if self.review {
            return Ok(Change::Trust);
        }
        let mut values = BTreeMap::new();
        let mut secrets = vec![];
        for setting in &view.manifest.as_ref().expect("valid plugin").settings {
            let raw = self.inputs[&setting.key].read(cx).content();
            if setting.kind == SettingType::Secret {
                if !raw.trim().is_empty() {
                    secrets.push(SavePluginSecret {
                        revision: self.revision.clone(),
                        key: setting.key.clone(),
                        secret: raw.to_owned(),
                    });
                } else if view.missing.contains(&setting.key) {
                    return Err(setting.title.clone());
                }
            } else {
                let value = parse(setting, raw).ok_or_else(|| setting.title.clone())?;
                if initial(view, setting) != raw {
                    values.insert(setting.key.clone(), value);
                }
            }
        }
        Ok(Change::Configure(values, secrets))
    }
}

fn line(label: impl Into<SharedString>, value: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .min_h(px(38.))
        .px(px(12.))
        .py(px(9.))
        .gap(px(12.))
        .child(div().flex_none().child(label.into()))
        .child(value)
}

fn group(lines: Vec<Div>) -> Div {
    div()
        .rounded(px(10.))
        .border_1()
        .border_color(p::card_border())
        .children(lines.into_iter().enumerate().map(|(i, line)| {
            line.when(i > 0, |line| {
                line.border_t_1().border_color(p::card_border_alpha(0.6))
            })
        }))
}

fn digest(hash: &str) -> Div {
    let mut column = div()
        .font_family(p::MONO_FONT)
        .text_size(px(11.5))
        .flex()
        .flex_col();
    for chunk in hash.as_bytes().chunks(32) {
        column = column.child(String::from_utf8_lossy(chunk).into_owned());
    }
    column
}

impl ChroShell {
    pub(super) fn open_plugin(&mut self, rev: &PluginRevision, cx: &mut Context<Self>) {
        let panel = &mut self.settings_state.plugins;
        if panel.busy || panel.project != Some(rev.project_id) {
            return;
        }
        let Some(view) = panel
            .views
            .iter()
            .find(|v| v.plugin == rev.plugin && v.sha256 == rev.sha256)
        else {
            return;
        };
        let Some(manifest) = view.manifest.as_ref() else {
            return;
        };
        let review = !trusted(view);
        let mut inputs = BTreeMap::new();
        if !review {
            for setting in &manifest.settings {
                let secret = setting.kind == SettingType::Secret;
                let placeholder = view
                    .secret_masks
                    .get(&setting.key)
                    .cloned()
                    .or_else(|| setting.placeholder.clone())
                    .unwrap_or_default();
                let input = build_text_input(cx, placeholder);
                input.update(cx, |input, cx| {
                    input.set_masked(secret);
                    input.set_content(initial(view, setting), cx);
                });
                inputs.insert(setting.key.clone(), input);
            }
        }
        panel.error = None;
        panel.dialog = Some(PluginDialog {
            revision: rev.clone(),
            review,
            inputs,
        });
        cx.notify();
    }

    fn submit_plugin(&mut self, cx: &mut Context<Self>) {
        let panel = &self.settings_state.plugins;
        let Some(dialog) = &panel.dialog else { return };
        let rev = &dialog.revision;
        let Some(view) = panel
            .views
            .iter()
            .find(|v| v.plugin == rev.plugin && v.sha256 == rev.sha256)
        else {
            return;
        };
        match dialog.change(view, cx) {
            Ok(change) => self.change_plugin(rev.clone(), change, cx),
            Err(title) => {
                self.settings_state.plugins.error = Some(format!(
                    "{} · {title}",
                    localized(self.locale(), "設定値を確認してください", "Check the value")
                ));
                cx.notify();
            }
        }
    }

    fn plugin_setting(
        &self,
        dialog: &PluginDialog,
        setting: &Setting,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = |ja, en| localized(self.locale(), ja, en);
        let input = &dialog.inputs[&setting.key];
        let label = div()
            .min_w_0()
            .flex_1()
            .child(setting.title.clone())
            .children(setting.help.clone().map(meta))
            .when(setting.required, |l| {
                l.child(meta(t("必須", "Required")).text_size(px(11.5)))
            });
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .py(px(9.))
            .child(label);
        if matches!(setting.kind, SettingType::Boolean | SettingType::Enum) {
            let mut options = if setting.kind == SettingType::Boolean {
                vec!["true".into(), "false".into()]
            } else {
                setting.options.clone()
            };
            if !setting.required {
                options.insert(0, String::new())
            }
            return row.child(
                div()
                    .max_w(px(280.))
                    .flex()
                    .flex_wrap()
                    .gap(px(4.))
                    .children(options.into_iter().enumerate().map(|(index, value)| {
                        let selected = input.read(cx).content() == value;
                        let label = if value.is_empty() {
                            t("未設定", "Unset").into()
                        } else {
                            value.clone()
                        };
                        let input = input.clone();
                        div()
                            .id(SharedString::from(format!(
                                "setting-{}-{index}",
                                setting.key
                            )))
                            .rounded(px(6.))
                            .px(px(8.))
                            .py(px(4.))
                            .text_size(px(12.))
                            .cursor_pointer()
                            .bg(p::hover())
                            .when(selected, |el| {
                                el.bg(p::primary_alpha(0.12)).text_color(p::blue())
                            })
                            .on_click(cx.surface_listener(move |_, _, _, cx| {
                                input.update(cx, |input, cx| input.set_content(value.clone(), cx));
                                cx.notify()
                            }))
                            .child(label)
                    })),
            );
        }
        let secret = setting.kind == SettingType::Secret;
        if secret {
            row = row
                .child(crate::shell::automations::lock_icon(11., p::quiet_text()))
                .child(meta(t("キーチェーン", "Keychain")).text_size(px(11.)));
        }
        row.child(
            input_chrome(input, cx)
                .w(px(if secret { 132. } else { 200. }))
                .h(px(22.))
                .flex()
                .items_center()
                .px(px(6.))
                .rounded(px(5.))
                .border_1()
                .border_color(p::card_border())
                .bg(p::card_bg())
                .child(input.clone()),
        )
    }

    pub(in crate::shell) fn plugin_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let panel = &self.settings_state.plugins;
        let dialog = panel.dialog.as_ref()?;
        if self.settings_state.settings_section != SettingsSection::Plugins
            || self.plugin_project() != Some(dialog.revision.project_id)
        {
            return None;
        }
        let view = panel
            .views
            .iter()
            .find(|v| v.plugin == dialog.revision.plugin && v.sha256 == dialog.revision.sha256)?;
        let manifest = view.manifest.as_ref()?;
        let review = dialog.review;
        let t = |ja, en| localized(self.locale(), ja, en);
        let name = &manifest.name;
        let title = if review && !view.plugin.starts_with("repo.") {
            t(
                "この Mac のプラグインを信頼しますか？",
                "Trust this local plugin?",
            )
            .into()
        } else if review {
            t(
                "リポジトリのプラグインを信頼しますか？",
                "Trust this repository plugin?",
            )
            .into()
        } else if self.locale() == Locale::Ja {
            format!("{name} の設定")
        } else {
            format!("{name} settings")
        };
        let description = if review {
            if view.approved_sha256.is_some() {
                t(
                    "プラグインの内容が変わりました。変更後の内容を信頼するまで実行しません。",
                    "The contents changed. The plugin stays off until trusted again.",
                )
            } else {
                t(
                    "プラグインの内容と必要な権限を確認してください。信頼するまで実行しません。",
                    "Check the contents and permissions. The plugin stays off until trusted.",
                )
            }
        } else {
            t(
                "設定項目はマニフェストの [[settings]] で定義されています。シークレットはキーチェーンに保存します。空欄のままなら、保存済みの値は変わりません。",
                "Fields come from [[settings]]. Secrets are kept in the keychain. Leave them blank to keep existing values.",
            )
        };
        let mut body = div()
            .id("plugin-dialog-scroll")
            .overflow_y_scroll()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(meta(description).text_size(px(12.5)).line_height(px(19.)));
        if review {
            let kind = match manifest.kind {
                PluginKind::Policy => t("承認ルール", "Approval rules"),
                PluginKind::Connector => t("受信コネクタ", "Intake connector"),
            };
            let mut rows = vec![
                line(
                    "ID",
                    div()
                        .font_family(p::MONO_FONT)
                        .text_size(px(12.))
                        .child(view.plugin.clone()),
                ),
                line(t("種類", "Kind"), kind),
                line(t("バージョン", "Version"), manifest.version.clone()),
                line("SHA-256", digest(&view.sha256)),
            ];
            if let Some(old) = &view.approved_sha256 {
                rows.push(line(t("前回信頼した内容", "Last trusted"), digest(old)))
            }
            body = body.child(group(rows));
        } else if !manifest.settings.is_empty() {
            body = body.child(group(
                manifest
                    .settings
                    .iter()
                    .map(|s| self.plugin_setting(dialog, s, cx))
                    .collect(),
            ));
        }
        let mut rows = vec![line(
            t("権限 (needs)", "Permissions (needs)"),
            permissions(manifest, self.locale(), true)
                .min_w_0()
                .flex_1(),
        )];
        if manifest.kind == PluginKind::Policy {
            let fail = match manifest.on_error {
                OnError::Deny => Decision::Deny,
                OnError::RequireApproval => Decision::RequireApproval,
            };
            rows.push(line(
                t("判定できないとき", "On error"),
                trial::verdict_badge(Some(fail), self.locale()),
            ));
        } else if !review {
            rows.push(line(
                t("受信 URL", "Endpoint"),
                meta(t(
                    "自動実行の作成後にコピーできます",
                    "Copy after creating an automation",
                )),
            ));
        }
        body = body.child(group(rows));
        if !review {
            body = body.children(manifest.description.clone().map(meta));
            for rule in &manifest.rules {
                body = body.child(
                    div()
                        .child(line(
                            rule.title.clone(),
                            trial::verdict_badge(Some(rule.decision), self.locale()),
                        ))
                        .child(meta(format!("{} · {}", rule.id, rule.reason))),
                );
            }
        }
        if !view.missing.is_empty() {
            body = body.child(warning(format!(
                "{} · {}",
                t("未設定", "Missing"),
                view.missing.join(", ")
            )))
        }
        body = body
            .children(view.last_error.clone().map(warning))
            .children(panel.error.clone().map(warning));
        let cancel = if review {
            t("あとで", "Not now")
        } else {
            t("キャンセル", "Cancel")
        };
        let save = if !review {
            t("保存", "Save")
        } else if view.missing.is_empty() {
            t("信頼して有効にする", "Trust and turn on")
        } else {
            t("信頼する", "Trust")
        };
        let footer = div()
            .flex()
            .justify_end()
            .gap(px(8.))
            .mt(px(12.))
            .child(button(
                "plugin-cancel",
                cancel,
                false,
                cx.surface_listener(|shell, _, _, cx| {
                    shell.settings_state.plugins.dismiss();
                    shell.settings_state.plugins.error = None;
                    cx.notify();
                }),
            ))
            .when(review || !manifest.settings.is_empty(), |row| {
                row.child(button(
                    "plugin-save",
                    save,
                    true,
                    cx.surface_listener(|shell, _, _, cx| shell.submit_plugin(cx)),
                ))
            });
        let modal = div()
            .id("plugin-dialog")
            .occlude()
            .w(px(if review { 480. } else { 540. }))
            .max_w_full()
            .max_h_full()
            .flex()
            .flex_col()
            .bg(p::canvas())
            .rounded(px(14.))
            .border_1()
            .border_color(p::card_border())
            .shadow(p::popover_shadows())
            .pt(px(16.))
            .px(px(18.))
            .pb(px(14.))
            .child(
                div()
                    .text_size(px(15.))
                    .line_height(px(24.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .mb(px(8.))
                    .child(title),
            )
            .child(body)
            .child(footer);
        Some(
            div()
                .id("plugin-overlay")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(p::backdrop())
                .p(px(24.))
                .child(modal)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_host::{open_fixture_project, open_window};

    #[test]
    fn settings_are_typed_and_secrets_never_enter_the_settings_map() {
        let mut s: Setting = serde_json::from_value(
            serde_json::json!({"key":"size","title":"Size","type":"integer"}),
        )
        .unwrap();
        assert_eq!(parse(&s, ""), Some(Value::Null));
        assert_eq!(parse(&s, "20"), Some(20.into()));
        assert!(parse(&s, "1.5").is_none());
        s.kind = SettingType::Boolean;
        assert_eq!(parse(&s, "false"), Some(false.into()));
        s.kind = SettingType::Enum;
        s.options = vec!["a".into()];
        assert!(parse(&s, "b").is_none());
        assert_eq!(parse(&s, "a"), Some("a".into()));
        s.kind = SettingType::Secret;
        assert!(parse(&s, "a").is_none());
    }

    #[gpui::test]
    fn a_mask_is_not_a_secret_and_new_secrets_use_only_the_write_only_request(
        cx: &mut gpui::TestAppContext,
    ) {
        let (shell, mut window) = open_window(
            Rc::new(crate::shell::host::ManualClock::new()),
            Default::default(),
            cx,
        );
        let project = open_fixture_project(&shell, &mut window);
        let view:PluginView=serde_json::from_value(serde_json::json!({
            "plugin":"repo.alerts","sha256":"b".repeat(64),"approved_sha256":"b".repeat(64),
            "trusted":true,"enabled":true,"settings":{"count":2},"secret_masks":{"key":"****1234"},"missing":[],
            "manifest":{"schema":1,"id":"alerts","name":"Alerts","kind":"connector","version":"1.0.0","chro":">=0.1.0",
            "settings":[{"key":"key","type":"secret","title":"Key"},{"key":"count","type":"integer","title":"Count"}]}
        })).unwrap();
        let rev = revision(project, &view);
        window.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.settings_state.plugins = PluginPanel {
                    project: Some(project),
                    views: vec![view.clone()],
                    ..Default::default()
                };
                shell.open_plugin(&rev, cx);
                let dialog = shell.settings_state.plugins.dialog.as_ref().unwrap();
                assert_eq!(dialog.inputs["key"].read(cx).content(), "");
                let Change::Configure(values, secrets) = dialog.change(&view, cx).unwrap() else {
                    panic!()
                };
                assert!(values.is_empty() && secrets.is_empty());
                let value = Uuid::new_v4().to_string();
                dialog.inputs["key"].update(cx, |input, cx| input.set_content(value.clone(), cx));
                dialog.inputs["count"].update(cx, |input, cx| input.set_content("3", cx));
                let Change::Configure(values, secrets) = dialog.change(&view, cx).unwrap() else {
                    panic!()
                };
                assert_eq!(values, BTreeMap::from([("count".into(), Value::from(3))]));
                assert_eq!(secrets.len(), 1);
                assert_eq!(secrets[0].key, "key");
                assert!(secrets[0].secret == value);
            })
        });
    }

    #[gpui::test]
    fn changed_hash_requires_a_fresh_review_bound_to_the_displayed_revision(
        cx: &mut gpui::TestAppContext,
    ) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window) = open_window(clock, Default::default(), cx);
        let project = open_fixture_project(&shell, &mut window);
        let mut view:PluginView=serde_json::from_value(serde_json::json!({
            "plugin":"repo.guard","sha256":"b".repeat(64),"approved_sha256":"a".repeat(64),
            "trusted":true,"enabled":false,"settings":{},"secret_masks":{},"missing":[],
            "manifest":{"schema":1,"id":"guard","name":"Guard","kind":"policy","version":"1.0.0","chro":">=0.1.0","needs":{"diff":{"read":true}}}
        })).unwrap();
        assert!(!trusted(&view));
        view.trusted = false;
        let rev = revision(project, &view);
        window.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_settings(cx);
                shell.settings_state.settings_section = SettingsSection::Plugins;
                shell.settings_state.plugins = PluginPanel {
                    project: Some(project),
                    views: vec![view],
                    trial: Some(trial::Trial::new(Locale::Ja, cx)),
                    ..Default::default()
                };
                shell.open_plugin(&rev, cx);
                let panel = &shell.settings_state.plugins;
                let dialog = panel.dialog.as_ref().unwrap();
                assert_eq!(dialog.revision.project_id, project);
                assert_eq!(dialog.revision.sha256, "b".repeat(64));
                assert!(matches!(
                    dialog.change(&panel.views[0], cx),
                    Ok(Change::Trust)
                ));
            })
        });
        window.run_until_parked();
        assert!(window.debug_bounds("plugin-save").is_some());
        window.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.handle_settings_escape(window, cx);
                assert!(shell.settings_state.plugins.dialog.is_none());
                assert!(shell.settings_state.settings_modal_open);
            })
        });
    }
}
