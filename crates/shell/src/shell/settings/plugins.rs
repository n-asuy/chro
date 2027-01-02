//! Repository plugins are scoped to the active project and exact revision.
use super::*;
use crate::automations::intake::localized;
use crate::input_chrome::build_text_input;
use crate::settings_view::SettingsSection;
use serde_json::Value;
use server_contract::plugins::*;
use server_contract::ProjectId;
use std::collections::BTreeMap;

mod dialog;
mod trial;

fn approval_colors() -> (gpui::Rgba, gpui::Rgba) {
    if p::is_dark() {
        (p::hex(0xf5b445), p::alpha(0xf5a524, 0.16))
    } else {
        (p::hex(0xa16207), p::alpha(0xf59e0b, 0.14))
    }
}

pub(in crate::shell) fn trusted(view: &PluginView) -> bool {
    view.trusted
        && !view.sha256.is_empty()
        && view.approved_sha256.as_deref() == Some(view.sha256.as_str())
}

pub(in crate::shell) fn plugin_tile(name: &str, size: f32) -> Div {
    let mut initials = name
        .chars()
        .filter(|c| c.is_uppercase())
        .take(2)
        .collect::<String>();
    if initials.is_empty() {
        initials = name.chars().take(2).collect::<String>().to_uppercase();
    }
    div()
        .size(px(size))
        .flex_none()
        .rounded(px(4.))
        .bg(p::hex(0x2f8f4e))
        .text_color(p::hex(0xffffff))
        .text_size(px(size / 2.))
        .font_weight(gpui::FontWeight::BOLD)
        .flex()
        .items_center()
        .justify_center()
        .child(initials)
}

#[derive(Default)]
pub(in crate::shell) struct PluginPanel {
    project: Option<ProjectId>,
    generation: u64,
    busy: bool,
    error: Option<String>,
    views: Vec<PluginView>,
    adding: Option<PluginKind>,
    dialog: Option<PluginDialog>,
    trial: Option<trial::Trial>,
}

struct PluginDialog {
    revision: PluginRevision,
    review: bool,
    inputs: BTreeMap<String, Entity<TextInput>>,
}

impl PluginPanel {
    pub(in crate::shell) fn dismiss(&mut self) -> bool {
        self.dialog.take().is_some()
    }
}

fn revision(project_id: ProjectId, v: &PluginView) -> PluginRevision {
    PluginRevision {
        project_id,
        plugin: v.plugin.clone(),
        sha256: v.sha256.clone(),
    }
}

enum Change {
    Trust,
    Enable(bool),
    Configure(BTreeMap<String, Value>, Vec<SavePluginSecret>),
}

impl Change {
    async fn apply(
        self,
        backend: &crate::services::backend::Backend,
        revision: PluginRevision,
    ) -> anyhow::Result<()> {
        let enabled = match self {
            Self::Trust => {
                let view = backend.trust_plugin(&revision).await?;
                if !trusted(&view) || !view.missing.is_empty() || view.enabled {
                    return Ok(());
                }
                true
            }
            Self::Enable(value) => value,
            Self::Configure(settings, secrets) => {
                if !settings.is_empty() {
                    backend
                        .save_plugin_settings(&SavePluginSettings { revision, settings })
                        .await?;
                }
                for secret in secrets {
                    backend.save_plugin_secret(&secret).await?;
                }
                return Ok(());
            }
        };
        backend
            .set_plugin_enabled(&SetPluginEnabled { revision, enabled })
            .await?;
        Ok(())
    }
}

impl ChroShell {
    fn plugin_project(&self) -> Option<ProjectId> {
        self.workspace
            .active_project()
            .and_then(|p| p.server_project_id)
    }

    pub(in crate::shell) fn load_plugins(&mut self, force: bool, cx: &mut Context<Self>) {
        let project = self.plugin_project();
        let panel = &mut self.settings_state.plugins;
        if panel.project != project {
            *panel = PluginPanel {
                project,
                generation: panel.generation.wrapping_add(1),
                ..Default::default()
            };
        } else if panel.busy || (!force && panel.trial.is_some()) {
            return;
        }
        let Some(id) = project else { return };
        let Some(backend) = self.backend() else {
            return;
        };
        let locale = self.locale();
        let panel = &mut self.settings_state.plugins;
        panel
            .trial
            .get_or_insert_with(|| trial::Trial::new(locale, cx))
            .clear();
        panel.dismiss();
        panel.busy = true;
        panel.error = None;
        panel.generation = panel.generation.wrapping_add(1);
        let generation = panel.generation;
        cx.spawn(async move |shell, cx| {
            let result = backend.plugins(id).await;
            let _ = shell.update(cx, |shell, cx| {
                let panel = &mut shell.settings_state.plugins;
                if panel.generation != generation {
                    return;
                }
                panel.busy = false;
                match result {
                    Ok(list) => panel.views = list.plugins,
                    Err(error) => {
                        panel.views.clear();
                        panel.error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn change_plugin(&mut self, revision: PluginRevision, change: Change, cx: &mut Context<Self>) {
        if Some(revision.project_id) != self.plugin_project() {
            self.load_plugins(true, cx);
            return;
        }
        let Some(backend) = self.backend() else {
            return;
        };
        let panel = &mut self.settings_state.plugins;
        if panel.busy {
            return;
        }
        panel.busy = true;
        panel.error = None;
        panel.dismiss();
        let generation = panel.generation;
        cx.spawn(async move |shell, cx| {
            let result = change.apply(&backend, revision).await;
            let _ = shell.update(cx, |shell, cx| {
                let panel = &mut shell.settings_state.plugins;
                if panel.generation != generation {
                    return;
                }
                panel.busy = false;
                // A group of keychain writes may have succeeded only in part.
                shell.load_plugins(true, cx);
                shell.settings_state.plugins.error = result.err().map(|error| error.to_string());
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::shell) fn append_plugins_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        bounds: crate::accessibility::LogicalRect,
    ) {
        for (i, view) in self.settings_state.plugins.views.iter().enumerate() {
            tree.add_container(
                parent,
                format!("{key}.plugin.{i}"),
                accesskit::Role::Group,
                format!(
                    "{} {}",
                    view.plugin,
                    view.last_error.as_deref().unwrap_or_default()
                ),
                bounds,
            );
        }
    }

    pub(in crate::shell) fn plugins_page(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.settings_state.settings_section != SettingsSection::Plugins {
            return div().into_any_element();
        }
        let t = |ja, en| localized(self.locale(), ja, en);
        let panel = &self.settings_state.plugins;
        let description = t(
            "承認ルールと受信コネクタを追加できます。リポジトリの .chro/plugins/ にある各プラグインは、現在の内容を信頼するまで無効です。シークレットはキーチェーンに保存します。",
            "Add approval rules and intake connectors. Repository plugins stay off until you trust their exact contents. Secrets are stored in the keychain.",
        );
        let header = settings_page_header(t("プラグイン", "Plugins"), Some(description.into()));
        let mut page = div()
            .w_full()
            .max_w(px(760.))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(header);
        let Some(project) = self.plugin_project() else {
            return page
                .child(t("プロジェクトを選択してください", "Select a project"))
                .into_any_element();
        };
        if panel.project != Some(project) {
            let shell = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = shell.update(cx, |shell, cx| shell.load_plugins(false, cx));
            });
            return page.into_any_element();
        }
        if panel.dialog.is_none() {
            if let Some(error) = &panel.error {
                page = page.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(warning(error.clone()))
                        .child(button(
                            "plugin-retry",
                            t("再読み込み", "Reload"),
                            false,
                            cx.surface_listener(|shell, _, _, cx| shell.load_plugins(true, cx)),
                        )),
                );
            }
        }
        let pending = panel
            .views
            .iter()
            .filter(|v| !trusted(v))
            .collect::<Vec<_>>();
        if !pending.is_empty() {
            let name = self
                .workspace
                .active_project()
                .and_then(|p| p.root.file_name())
                .unwrap_or_default()
                .to_string_lossy();
            let count = pending.len();
            let repository_only = pending.iter().all(|v| v.plugin.starts_with("repo."));
            let location = if repository_only {
                format!("{name}/.chro/plugins/")
            } else {
                t("この Mac とリポジトリ", "This Mac and repository").to_owned()
            };
            let description = if self.locale() == Locale::Ja {
                format!("{location} · {count} 件は信頼するまで無効です")
            } else {
                format!("{location} · {count} untrusted · Off until trusted")
            };
            page = page.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(16.))
                    .py(px(12.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(p::alpha(0xf59e0b, 0.45))
                    .bg(approval_colors().1)
                    .child(crate::shell::automations::lock_icon(
                        16.,
                        approval_colors().0,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(
                                if repository_only {
                                    t(
                                        "リポジトリのプラグインを信頼しますか？",
                                        "Trust the plugins in this repository?",
                                    )
                                } else {
                                    t("プラグインを信頼しますか？", "Trust these plugins?")
                                },
                            ))
                            .child(meta(description)),
                    )
                    .when_some(pending.iter().find(|v| v.manifest.is_some()), |row, v| {
                        let rev = revision(project, v);
                        row.child(button(
                            "plugin-review",
                            t("確認", "Review"),
                            true,
                            cx.surface_listener(move |shell, _, _, cx| shell.open_plugin(&rev, cx)),
                        ))
                    }),
            );
        }
        for v in panel.views.iter().filter(|v| v.manifest.is_none()) {
            page = page.child(warning(format!(
                "{} · {}",
                v.plugin,
                v.last_error
                    .as_deref()
                    .unwrap_or(t("マニフェストが無効です", "Invalid manifest"))
            )));
        }
        for (kind, title, desc) in [
            (
                PluginKind::Policy,
                t("承認ルール", "Approval rules"),
                t(
                    "エージェントの操作を止める条件",
                    "When to stop an agent's action",
                ),
            ),
            (
                PluginKind::Connector,
                t("受信コネクタ", "Intake connectors"),
                t("自動実行のトリガー", "Automation triggers"),
            ),
        ] {
            let rows = panel
                .views
                .iter()
                .filter_map(|v| {
                    v.manifest
                        .as_ref()
                        .filter(|m| m.kind == kind)
                        .map(|m| (v, m))
                })
                .enumerate()
                .map(|(i, (v, m))| self.plugin_row(revision(project, v), v, m, i > 0, cx))
                .collect::<Vec<_>>();
            let adding = panel.adding == Some(kind);
            let add = button(
                format!("plugin-add-{kind:?}"),
                if adding {
                    t("閉じる", "Close")
                } else {
                    t("＋ 追加", "+ Add")
                },
                false,
                cx.surface_listener(move |shell, _, _, cx| {
                    shell.settings_state.plugins.adding = (!adding).then_some(kind);
                    cx.notify();
                }),
            );
            let group = section(title, desc, Some(add)).when(adding, |group| {
                let kind = match kind {
                    PluginKind::Policy => "policy",
                    PluginKind::Connector => "connector",
                };
                let instructions = if self.locale() == Locale::Ja {
                    format!("リポジトリの .chro/plugins/<id>/chro-plugin.toml に kind = \"{kind}\" を記述し、再読み込みしてください。")
                } else {
                    format!("Add a manifest with kind = \"{kind}\" to .chro/plugins/<id>/chro-plugin.toml in the repository, then reload.")
                };
                let reload = button(
                    "plugin-refresh",
                    t("再読み込み", "Reload"),
                    false,
                    cx.surface_listener(|shell, _, _, cx| {
                        shell.settings_state.plugins.adding = None;
                        shell.load_plugins(true, cx);
                    }),
                );
                group.child(
                    div().flex().items_center().gap(px(12.))
                        .child(meta(instructions).flex_1()).child(reload),
                )
            });
            page = page.child(
                group.child(
                    settings_card()
                        .border_color(p::card_border())
                        .when(rows.is_empty(), |card| {
                            card.child(div().px(px(16.)).py(px(12.)).child(meta(if panel.busy {
                                t("読み込み中…", "Loading…")
                            } else {
                                t("プラグインはありません", "No plugins")
                            })))
                        })
                        .children(rows),
                ),
            );
        }
        if let Some(trial) = &panel.trial {
            page = page.child(self.trial_panel(trial, cx));
        }
        page.into_any_element()
    }

    fn plugin_row(
        &self,
        rev: PluginRevision,
        v: &PluginView,
        m: &Manifest,
        border: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let locale = self.locale();
        let t = |ja, en| localized(locale, ja, en);
        let policy = m.kind == PluginKind::Policy;
        let enabled = trusted(v) && v.enabled;
        let disabled = self.settings_state.plugins.busy || !trusted(v) || !v.missing.is_empty();
        let source = if v.plugin.starts_with("repo.") {
            t("リポジトリ", "Repository")
        } else {
            t("この Mac", "This Mac")
        };
        let summary = if policy {
            format!("{} · {} {}", source, m.rules.len(), t("ルール", "rules"))
        } else {
            format!(
                "{} · {}",
                source,
                t("自動実行のトリガー", "Automation trigger")
            )
        };
        let open = rev.clone();
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(16.))
            .py(px(10.))
            .when(border, |row| {
                row.border_t_1().border_color(p::card_border_alpha(0.7))
            })
            .child(if policy {
                crate::shell::automations::lock_icon(16., p::muted())
            } else {
                plugin_tile(&m.name, 16.).into_any_element()
            })
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .line_height(px(18.))
                            .child(
                                div()
                                    .min_w_0()
                                    .ellipsize()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .when(policy, |el| {
                                        el.font_family(p::MONO_FONT).text_size(px(12.5))
                                    })
                                    .child(if policy { m.id.clone() } else { m.name.clone() }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(p::quiet_text())
                                    .child(m.version.clone()),
                            )
                            .child(meta(summary).min_w_0().ellipsize()),
                    )
                    .child(permissions(m, locale, false).when(!enabled, |el| el.opacity(0.65)))
                    .children(v.last_error.clone().map(warning))
                    .when(!v.missing.is_empty(), |el| {
                        el.child(warning(format!(
                            "{} · {}",
                            t("未設定", "Missing"),
                            v.missing.join(", ")
                        )))
                    }),
            )
            .child(button(
                format!("plugin-open-{}", v.plugin),
                if trusted(v) {
                    t("設定", "Settings")
                } else {
                    t("確認", "Review")
                },
                false,
                cx.surface_listener(move |shell, _, _, cx| shell.open_plugin(&open, cx)),
            ))
            .child(crate::settings_view::switch(
                SharedString::from(format!("plugin-enabled-{}", v.plugin)),
                enabled,
                disabled,
                cx.surface_listener(move |shell, _, _, cx| {
                    shell.change_plugin(rev.clone(), Change::Enable(!enabled), cx)
                }),
            ))
    }
}

fn section(title: &'static str, desc: &'static str, action: Option<AnyElement>) -> Div {
    div().flex().flex_col().gap(px(8.)).child(
        div()
            .px(px(2.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(meta(desc).flex_1())
            .children(action),
    )
}

fn meta(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(p::muted())
        .child(text.into())
}
fn warning(text: String) -> Div {
    meta(text).text_color(p::error_text())
}

fn button(
    id: impl Into<SharedString>,
    label: &'static str,
    primary: bool,
    click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let id = id.into();
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .flex_none()
        .h(px(28.))
        .px(px(11.))
        .rounded(px(7.))
        .flex()
        .items_center()
        .border_1()
        .border_color(p::card_border())
        .bg(p::card_bg())
        .text_size(px(12.))
        .cursor_pointer()
        .when(primary, |b| {
            b.bg(p::blue())
                .border_color(p::blue())
                .text_color(p::primary_foreground())
        })
        .hover(|s| s.opacity(0.8))
        .on_click(click)
        .child(label)
        .into_any_element()
}

fn permissions(m: &Manifest, locale: Locale, detail: bool) -> Div {
    let t = |ja, en| localized(locale, ja, en);
    let mut chips = div().flex().flex_wrap().items_center().gap(px(6.));
    let badge = |text: String, glyph: &'static str| {
        let net = glyph == "link";
        div()
            .min_h(px(20.))
            .flex()
            .items_center()
            .px(px(7.))
            .rounded(px(5.))
            .border_1()
            .border_color(p::card_border())
            .bg(p::surface_secondary())
            .text_size(px(11.5))
            .text_color(p::icon_fg())
            .when(net, |b| {
                b.bg(p::primary_alpha(0.08))
                    .border_color(p::primary_alpha(0.3))
                    .text_color(p::blue())
            })
            .gap(px(5.))
            .child(icon(glyph, 11., if net { p::blue() } else { p::muted() }))
            .child(text)
    };
    let needs = &m.needs;
    let diff = needs.diff.as_ref().is_some_and(|d| d.read);
    let command = needs.command.as_ref().is_some_and(|c| c.inspect);
    if !detail
        && m.kind == PluginKind::Policy
        && needs.net.as_ref().is_none_or(|net| net.https.is_empty())
    {
        let label = match (diff, command) {
            (true, true) => t(
                "差分とコマンドの検査のみ・通信なし",
                "Reads diffs and commands only · No network",
            ),
            (true, false) => t("差分の検査のみ・通信なし", "Reads diffs only · No network"),
            (false, true) => t(
                "コマンドの検査のみ・通信なし",
                "Reads commands only · No network",
            ),
            (false, false) => t("通信なし", "No network"),
        };
        chips = chips.child(badge(label.into(), "eye"));
    } else {
        if diff {
            chips = chips.child(badge("diff.read".into(), "file-diff"));
        }
        if command {
            chips = chips.child(badge("command.inspect".into(), "terminal"));
        }
        if let Some(net) = needs.net.as_ref().filter(|n| !n.https.is_empty()) {
            for host in &net.https {
                chips = chips.child(badge(format!("HTTPS: {host}"), "link"));
            }
        } else {
            chips = chips.child(badge(t("通信なし", "No network").into(), "eye-off"));
        }
    }
    if let Some(keys) = needs.secret.as_ref().filter(|k| !k.is_empty()) {
        if detail {
            for key in keys {
                chips = chips.child(badge(format!("secret · {key}"), "asterisk"));
            }
        } else {
            chips = chips.child(badge(
                format!("{} {} · Keychain", t("シークレット", "Secrets"), keys.len()),
                "asterisk",
            ));
        }
    } else if detail {
        chips = chips.child(badge(
            t("シークレットなし", "No secrets").into(),
            "asterisk",
        ));
    }
    if !detail {
        chips = chips.child(badge(t("宣言形式", "Declarative").into(), "file-text"));
    }
    chips
}
