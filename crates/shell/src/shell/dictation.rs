//! Native dictation controls shared by mounted composers.
use super::accessibility::painted::PaintedNode;
use super::*;
use crate::accessibility::NodeState;
use crate::dictation_control::{Endpoint, Form, KeyUpdate, Status};
use crate::dictation_flow::{Notice, Phase, VoiceStatus};
use gpui::FontWeight;
use ui_core::host::{SpeechModel, VoiceCommand, VoiceEvent};

const LANGUAGE_KEY: &str = "chro:dictation-language";

impl ChroShell {
    pub(super) fn voice_text(&self, en: &'static str, ja: &'static str) -> &'static str {
        if self.locale() == Locale::Ja {
            ja
        } else {
            en
        }
    }

    pub(super) fn dictation_languages(&self) -> impl Iterator<Item = (String, String)> + '_ {
        let locale = self.locale();
        self.dictation.languages().iter().map(move |(code, label)| {
            let name = crate::edge::language::name(code, locale);
            let label = if name == code {
                label.clone()
            } else {
                name.to_owned()
            };
            (code.clone(), label)
        })
    }

    /// Whether this host can dictate at all.
    pub(super) fn voice_supported(&self) -> bool {
        self.host
            .capabilities()
            .contains(&ui_core::host::Capability::Speech)
    }

    /// Sends a voice command; a refusal is reported in the log.
    pub(super) fn voice(&self, command: VoiceCommand, cx: &mut App) {
        let sent = self.host.voice(command);
        cx.foreground_executor()
            .spawn(async move {
                if let Err(error) = sent.await {
                    tracing::warn!(%error, "voice command failed");
                }
            })
            .detach();
    }

    /// Follows the host's voice events for this window and asks for the
    /// current speech status.
    pub(super) fn start_dictation_events(&mut self, cx: &mut Context<Self>) {
        if self.dictation.subscribed || !self.voice_supported() {
            return;
        }
        self.dictation.subscribed = true;
        self.sync_connection(false, cx);
        let mut events = self.host.voice_events();
        cx.spawn(async move |shell, cx| {
            use futures::StreamExt as _;
            while let Some(event) = events.next().await {
                let Ok(event) = event else {
                    continue;
                };
                if shell
                    .update(cx, |shell, cx| shell.apply_voice_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        self.voice(VoiceCommand::ProbeStatus, cx);
        // Window destruction cancels a pending permission request as well.
        cx.on_release(move |shell, cx| {
            if let Some(owner) = shell.voice_owner() {
                shell.voice(VoiceCommand::Cancel { owner }, cx);
            }
            if let Some(owner) = shell.edge.voice.cancel() {
                shell.voice(VoiceCommand::Cancel { owner }, cx);
            }
        })
        .detach();
    }

    fn apply_voice_event(&mut self, event: VoiceEvent, cx: &mut Context<Self>) {
        // The edge's voice gesture takes its own events.
        if self.edge.voice.receive(&event) {
            cx.notify();
            return;
        }
        let own = |shell: &Self, owner: &str, generation: u64| {
            shell.voice_owner().as_deref() == Some(owner)
                && shell.dictation.flow.generation == generation
        };
        match event {
            VoiceEvent::Status {
                supported,
                model,
                total_bytes,
                languages,
            } => {
                self.sync_connection(false, cx);
                if model == SpeechModel::Installed
                    && matches!(self.dictation.notice, Some((_, Notice::Model)))
                {
                    self.dictation.notice = None;
                }
                self.dictation.voice = Some(VoiceStatus {
                    supported,
                    model,
                    total_bytes,
                    languages,
                });
            }
            VoiceEvent::Level {
                owner,
                generation,
                levels,
                ..
            } => {
                if !own(self, &owner, generation) {
                    return;
                }
                self.dictation.levels.extend(levels);
                while self.dictation.levels.len() > 48 {
                    self.dictation.levels.pop_front();
                }
            }
            VoiceEvent::Partial {
                owner,
                generation,
                pieces,
            } => {
                if !own(self, &owner, generation) {
                    return;
                }
                self.dictation.partial = ui_core::speech_text::join_pieces(&pieces);
            }
            VoiceEvent::Started { owner, generation } => {
                if !own(self, &owner, generation) {
                    // Every window receives this event. Only the owner may cancel
                    // capture, and it already does so on cancellation or release.
                    return;
                }
                self.dictation.flow.started(generation, ShellHost::now(cx));
                self.watch_dictation_target(cx);
                if self.dictation.flow.send {
                    self.finish_dictation(true, cx);
                }
            }
            VoiceEvent::Blocked {
                owner,
                generation,
                reason,
            } => {
                if !own(self, &owner, generation) {
                    return;
                }
                let Some(tab) = self.dictation.flow.cancel() else {
                    return;
                };
                let notice = match reason.as_str() {
                    crate::voice_reason::MODEL_MISSING => Notice::Model,
                    crate::voice_reason::MICROPHONE | crate::voice_reason::SCREEN_RECORDING => {
                        Notice::Blocked
                    }
                    crate::voice_reason::BUSY => Notice::Failed(
                        self.voice_text(
                            "Another gesture is using the microphone.",
                            "ほかの操作でマイクを使っています。",
                        )
                        .into(),
                    ),
                    crate::voice_reason::CANCELLED => {
                        cx.notify();
                        return;
                    }
                    other => Notice::Failed(other.to_owned()),
                };
                self.dictation.notice = Some((tab, notice));
            }
            VoiceEvent::Final {
                owner,
                generation,
                pieces,
                error,
            } => {
                if self.voice_owner().as_deref() != Some(owner.as_str()) {
                    return;
                }
                self.complete_dictation(generation, pieces, error, cx);
            }
            VoiceEvent::Stopped { .. } => {}
        }
        cx.notify();
    }

    /// While recording, a composer that is paged away or closed finishes into
    /// its own draft, and the recording clock keeps moving.
    fn watch_dictation_target(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |shell, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(33))
                .await;
            let recording = shell.update(cx, |shell, cx| {
                if shell.dictation.flow.phase == Phase::Idle {
                    return false;
                }
                let target = shell.dictation.flow.target;
                let visible = target
                    .is_some_and(|target| shell.visible_dictation_targets().contains(&target));
                if !visible {
                    shell.finish_dictation(false, cx);
                }
                cx.notify();
                true
            });
            if !matches!(recording, Ok(true)) {
                break;
            }
        })
        .detach();
    }

    fn dictation_window_targets(&self) -> Vec<TabId> {
        if self.is_edge() {
            return Vec::new();
        }
        self.workspace
            .layout
            .leaves()
            .iter()
            .filter_map(|leaf| {
                leaf.active_tab_id
                    .or_else(|| self.empty_pane_drafts.get(&leaf.id).map(|tab| tab.id))
            })
            .filter(|id| self.composers.contains_key(id))
            .collect()
    }

    fn dictation_card_targets(&self) -> Vec<TabId> {
        let card = if self.inbox_panel.open {
            self.inbox_card_tab()
        } else if self.is_edge() {
            self.session_cards.active_card
        } else {
            None
        };
        card.filter(|id| {
            self.card_surface(*id)
                .is_some_and(|surface| surface.cover.is_none())
        })
        .into_iter()
        .collect()
    }

    fn visible_dictation_targets(&self) -> Vec<TabId> {
        self.dictation_window_targets()
            .into_iter()
            .chain(self.dictation_card_targets())
            .collect()
    }

    fn voice_owner(&self) -> Option<String> {
        self.dictation.flow.target.map(|tab| {
            format!(
                "{}:{tab}:{}",
                self.window_id, self.dictation.flow.generation
            )
        })
    }

    pub(super) fn handle_dictation_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.voice_supported() || self.modal_surface_except_inbox() {
            return false;
        }
        let key = event.keystroke.key.to_lowercase();
        let m = event.keystroke.modifiers;
        let focused = self
            .composers
            .iter()
            .find(|(_, input)| input.read(cx).focus_handle().is_focused(window))
            .map(|(id, _)| *id);
        if key == "escape"
            && self.dictation.flow.phase != Phase::Idle
            && focused == self.dictation.flow.target
            && !focused
                .and_then(|tab| self.composers.get(&tab))
                .is_some_and(|input| input.read(cx).is_composing())
            && !self.composer_popovers.contains_key(&focused.unwrap())
        {
            self.cancel_dictation(cx);
        } else if crate::dictation_flow::shortcut(&key, m.platform, m.shift, m.control, m.alt) {
            if !self.toggle_dictation_from_native(window, cx) {
                return false;
            }
        } else {
            return false;
        }
        window.prevent_default();
        cx.stop_propagation();
        true
    }

    /// AppKit also routes the chord here when a native browser has focus.
    pub fn toggle_dictation_from_native(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.voice_supported() || self.modal_surface_except_inbox() {
            return false;
        }
        if self.dictation.flow.phase != Phase::Idle {
            self.finish_dictation(false, cx);
            return true;
        }
        let focused = self
            .composers
            .iter()
            .find(|(_, input)| input.read(cx).focus_handle().is_focused(window))
            .map(|(id, _)| *id);
        let target = crate::dictation_flow::shortcut_target(
            focused,
            self.last_used_composer_tab,
            &self.dictation_window_targets(),
            &self.dictation_card_targets(),
        );
        if let Some(target) = target {
            self.toggle_dictation(target, cx);
            true
        } else {
            false
        }
    }

    pub(super) fn toggle_dictation(&mut self, tab: TabId, cx: &mut Context<Self>) {
        if self.dictation.flow.phase != Phase::Idle {
            self.finish_dictation(false, cx);
            return;
        }
        if !self.voice_supported() || !self.composer_destination_available(tab, cx) {
            return;
        }
        if !self.dictation.model_installed() {
            self.dictation.notice = Some((tab, Notice::Model));
            cx.notify();
            return;
        }
        self.dictation.notice = None;
        self.dictation.partial.clear();
        self.dictation.levels.clear();
        let generation = self.dictation.flow.begin(tab, ShellHost::now(cx));
        let owner = self
            .voice_owner()
            .expect("a beginning dictation has a target");
        let language = self
            .draft_ui_state
            .get(LANGUAGE_KEY)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        // The host answers with a Started or Blocked event.
        let start = self.host.voice(VoiceCommand::Start {
            owner,
            generation,
            language,
            live: false,
        });
        cx.spawn(async move |shell, cx| {
            if let Err(error) = start.await {
                let _ = shell.update(cx, |shell, cx| {
                    if shell.dictation.flow.generation == generation {
                        shell.dictation.flow.cancel();
                        shell.dictation.notice = Some((tab, Notice::Failed(error.to_string())));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn finish_dictation(&mut self, send: bool, cx: &mut Context<Self>) {
        if self.dictation.flow.phase == Phase::Starting {
            self.cancel_dictation(cx);
            return;
        }
        let Some((tab, generation)) = self.dictation.flow.finish(send, ShellHost::now(cx)) else {
            return;
        };
        let owner = self
            .voice_owner()
            .expect("a finishing dictation has a target");
        // The host answers with the Final event.
        let stop = self.host.voice(VoiceCommand::Stop { owner });
        cx.spawn(async move |shell, cx| {
            if let Err(error) = stop.await {
                let _ = shell.update(cx, |shell, cx| {
                    if shell.dictation.flow.generation == generation {
                        shell.dictation.flow.cancel();
                        shell.dictation.notice = Some((tab, Notice::Failed(error.to_string())));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// Puts the final transcript of recording `generation` into its
    /// composer, or its draft when the composer is not mounted.
    fn complete_dictation(
        &mut self,
        generation: u64,
        pieces: Vec<String>,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(done) = self.dictation.flow.complete(generation, &pieces, error) else {
            return;
        };
        let window = self.window_handle;
        let shell = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = window.update(cx, |_view, window, app| {
                let _ = shell.update(app, |shell, cx| {
                    if !done.text.is_empty() {
                        if let Some(input) = shell.composers.get(&done.target).cloned() {
                            let focused = input.read(cx).focus_handle().is_focused(window);
                            let (text, atoms, cursor) = input.update(cx, |input, cx| {
                                input.insert_dictated(&done.text, focused, cx)
                            });
                            shell.on_composer_document_change(done.target, text, atoms, cursor, cx);
                        } else {
                            let mut draft = shell.stored_draft(done.target).unwrap_or_else(|| {
                                StoredPromptDraft::plain_text("", shell.now_millis())
                            });
                            let text = draft.text_content();
                            draft.set_text_content(
                                format!(
                                    "{text}{}{words}",
                                    ui_core::speech_text::space_between(&text, &done.text),
                                    words = done.text
                                ),
                                shell.now_millis(),
                            );
                            shell.save_composer_draft(done.target, draft);
                        }
                    }
                    if let Some(reason) = done.error {
                        shell.dictation.notice = Some((done.target, Notice::Failed(reason)));
                    } else if done.text.is_empty() {
                        shell.dictation.notice = Some((done.target, Notice::Silent));
                    }
                    if done.send {
                        if let Some(input) = shell.composers.get(&done.target).cloned() {
                            let text = input.read(cx).content().to_owned();
                            shell.submit_tab_composer(done.target, text, cx);
                        }
                    }
                    cx.notify();
                });
            });
        });
    }

    pub(super) fn cancel_dictation(&mut self, cx: &mut Context<Self>) {
        let owner = self.voice_owner();
        self.dictation.flow.cancel();
        self.dictation.partial.clear();
        if let Some(owner) = owner {
            self.voice(VoiceCommand::Cancel { owner }, cx);
        }
        cx.notify();
    }

    pub(super) fn voice_model_action(&mut self, cx: &mut Context<Self>) {
        let command = match self.dictation.voice.as_ref().map(|voice| &voice.model) {
            Some(SpeechModel::Downloading { .. }) => VoiceCommand::CancelDownload,
            Some(SpeechModel::Installed) => VoiceCommand::RemoveModel,
            _ => VoiceCommand::DownloadModel,
        };
        self.voice(command, cx);
        cx.notify();
    }

    /// What the dictation notice says about the speech model, and the one
    /// action that moves it forward.
    pub(super) fn voice_model_notice(&self) -> NoticeContent {
        let (model, total_bytes) = self
            .dictation
            .voice
            .as_ref()
            .map_or((SpeechModel::Absent, 0), |voice| {
                (voice.model.clone(), voice.total_bytes)
            });
        match model {
            SpeechModel::Installed => NoticeContent {
                icon: "circle-check",
                tone: p::muted(),
                title: self
                    .voice_text("Ready. Speech stays on this Mac.", "音声入力を使えます。音声は外部に送信されません。")
                    .into(),
                detail: None,
                action: Some(self.voice_text("Remove model", "モデルを削除")),
            },
            SpeechModel::Downloading { received_bytes } => NoticeContent {
                icon: "cloud-download",
                tone: p::muted(),
                title: format!(
                    "{} {:.0}% · {:.2} / {:.2} GB",
                    self.voice_text("Downloading", "ダウンロード中"),
                    received_bytes as f64 / total_bytes.max(1) as f64 * 100.,
                    received_bytes as f64 / 1e9,
                    total_bytes as f64 / 1e9
                ),
                detail: None,
                action: Some(self.voice_text("Cancel", "中止")),
            },
            SpeechModel::Failed(reason) => NoticeContent {
                icon: "circle-alert",
                tone: p::deleted(),
                title: self
                    .voice_text("Download failed.", "ダウンロードに失敗しました。")
                    .into(),
                detail: Some(reason),
                action: Some(self.voice_text("Retry", "再試行")),
            },
            SpeechModel::Absent => NoticeContent {
                icon: "cloud-download",
                tone: p::muted(),
                title: self
                    .voice_text("Download 2.52 GB to dictate on this Mac. No audio is uploaded.", "音声入力には音声認識モデル（2.52 GB）のダウンロードが必要です。音声は外部に送信されません。")
                    .into(),
                detail: None,
                action: Some(self.voice_text("Download", "ダウンロード")),
            },
        }
    }

    fn dictation_notice_content(&self, notice: &Notice) -> NoticeContent {
        match notice {
            Notice::Model => self.voice_model_notice(),
            Notice::Blocked => NoticeContent {
                icon: "circle-alert",
                tone: p::warning(),
                title: self
                    .voice_text(
                        "Microphone access is off. Allow Chro in System Settings.",
                        "マイクへのアクセスがオフです。システム設定で Chro にマイクの使用を許可してください。",
                    )
                    .into(),
                detail: None,
                action: Some(self.voice_text("Open Settings", "設定を開く")),
            },
            Notice::Silent => NoticeContent {
                icon: "mic",
                tone: p::muted(),
                title: self
                    .voice_text("No speech was heard.", "音声を聞き取れませんでした。")
                    .into(),
                detail: None,
                action: None,
            },
            Notice::Failed(reason) => NoticeContent {
                icon: "circle-alert",
                tone: p::deleted(),
                title: self
                    .voice_text("Dictation failed.", "音声入力に失敗しました。")
                    .into(),
                detail: Some(reason.clone()),
                action: None,
            },
        }
    }

    /// One notice line: status icon, message with an optional one-line
    /// technical detail, then the action. Shared by the composer notice and
    /// the dictation settings card so both speak the same way.
    fn dictation_notice_row(
        &self,
        content: NoticeContent,
        on_action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let action = content.action.map(|label| {
            native_button(
                "dictation-notice-action",
                label,
                true,
                false,
                ui_core::ButtonVariant::Outline,
                cx.listener(move |shell, _, _, cx| on_action(shell, cx)),
            )
        });
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(12.))
            .line_height(px(16.))
            .child(icon(content.icon, 14., content.tone).flex_none())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().text_color(p::text()).child(content.title))
                    .when_some(content.detail, |v, detail| {
                        v.child(
                            div()
                                .text_size(px(11.))
                                .text_color(p::muted())
                                .line_clamp(2)
                                .child(detail),
                        )
                    }),
            )
            .children(action)
    }

    pub(super) fn dictation_notice(
        &self,
        tab: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (_, notice) = self
            .dictation
            .notice
            .as_ref()
            .filter(|(id, _)| *id == tab)?;
        let blocked = matches!(notice, Notice::Blocked);
        let content = self.dictation_notice_content(notice);
        let dismiss = div()
            .id("dictation-dismiss")
            .size(px(24.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(p::hover()))
            .tooltip_text(
                cx,
                self.voice_text("Dismiss", "閉じる"),
                ui_core::MOTION.tooltip_dense_delay,
            )
            .on_click(cx.listener(|shell, _, _, cx| {
                shell.dictation.notice = None;
                cx.notify();
            }))
            .child(icon("x", 14., p::muted()));
        Some(
            self.dictation_notice_row(
                content,
                move |shell, cx| {
                    if blocked {
                        shell.voice(VoiceCommand::OpenMicrophoneSettings, cx);
                    } else {
                        shell.voice_model_action(cx);
                    }
                },
                cx,
            )
            .min_h(px(32.))
            .py(px(4.))
            .pl(px(10.))
            .pr(px(4.))
            .rounded(px(8.))
            .bg(p::composer_tray_bg())
            .when(matches!(notice, Notice::Model), |row| {
                row.child(native_button(
                    "dictation-settings",
                    self.voice_text("Settings…", "設定…"),
                    true,
                    false,
                    ui_core::ButtonVariant::Outline,
                    cx.listener(|shell, _, _, cx| {
                        shell.set_settings_section(
                            crate::settings_view::SettingsSection::General,
                            cx,
                        );
                        shell.open_settings(cx);
                    }),
                ))
            })
            .child(dismiss)
            .into_any_element(),
        )
    }

    pub(super) fn dictation_microphone(
        &self,
        tab: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.voice_supported().then(|| {
            self.laid_out_for(
                vec![format!("dictation.start:{tab}")],
                div()
                    .id(SharedString::from(format!("dictation-mic-{tab}")))
                    .size(px(32.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .cursor_pointer()
                    .hover(|s| s.bg(p::hover()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |shell, _, _, cx| shell.toggle_dictation(tab, cx)))
                    .tooltip_text(
                        cx,
                        format!("{} ⇧⌘D", self.voice_text("Dictate", "音声入力")),
                        ui_core::MOTION.tooltip_dense_delay,
                    )
                    .child(icon("mic", 16., p::muted()))
                    .into_any_element(),
            )
        })
    }

    pub(super) fn dictation_controls(
        &self,
        tab: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.dictation.flow.target != Some(tab) {
            return None;
        }
        let phase = self.dictation.flow.phase;
        let seconds = if phase == Phase::Reading {
            self.dictation.flow.captured
        } else {
            ShellHost::now(cx).saturating_duration_since(self.dictation.flow.since)
        }
        .as_secs();
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .h(px(36.))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .overflow_hidden()
                        .children(self.dictation.levels.iter().map(|level| {
                            div()
                                .w(px(3.))
                                .h(px(2. + level * 22.))
                                .rounded_full()
                                .bg(p::blue())
                        })),
                )
                .when(phase != Phase::Starting, |controls| {
                    controls.child(
                        div()
                            .text_size(px(12.))
                            .text_color(p::muted())
                            .child(format!("{}:{:02}", seconds / 60, seconds % 60)),
                    )
                })
                .child(
                    self.laid_out_for(
                        vec!["dictation.cancel".into()],
                        div()
                            .id("dictation-cancel")
                            .size(px(32.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_click(cx.listener(|shell, _, _, cx| shell.cancel_dictation(cx)))
                            .tooltip_text(
                                cx,
                                self.voice_text("Cancel · Esc", "キャンセル · Esc"),
                                ui_core::MOTION.tooltip_dense_delay,
                            )
                            .child(icon("x", 16., p::muted())),
                    ),
                )
                .child(
                    self.laid_out_for(
                        vec!["dictation.finish".into()],
                        div()
                            .id("dictation-finish")
                            .size(px(32.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(p::send_bg())
                            .when(phase == Phase::Recording, |v| {
                                v.cursor_pointer().on_click(
                                    cx.listener(|shell, _, _, cx| {
                                        shell.finish_dictation(false, cx)
                                    }),
                                )
                            })
                            .tooltip_text(
                                cx,
                                self.voice_text("Finish · ⇧⌘D", "完了 · ⇧⌘D"),
                                ui_core::MOTION.tooltip_dense_delay,
                            )
                            .child(if phase == Phase::Recording {
                                icon("check", 16., p::send_mark()).into_any_element()
                            } else {
                                crate::icons::spinner(14., p::send_mark())
                            }),
                    ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn set_dictation_language(&mut self, code: &str, cx: &mut Context<Self>) {
        if !code.is_empty()
            && !self
                .dictation
                .languages()
                .iter()
                .any(|(known, _)| known == code)
        {
            return;
        }
        let value = if code.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::Value::String(code.into())
        };
        self.draft_ui_state
            .insert(LANGUAGE_KEY.into(), value.clone());
        self.api.set_ui_value(LANGUAGE_KEY.into(), Some(value));
        cx.notify();
    }

    pub(super) fn dictation_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.voice_supported() {
            return div().into_any_element();
        }
        let chosen = self
            .draft_ui_state
            .get(LANGUAGE_KEY)
            .and_then(serde_json::Value::as_str);
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .px(px(2.))
                    .text_size(px(crate::settings_view::SETTINGS_SECTION_TITLE_SIZE))
                    .line_height(px(crate::settings_view::SETTINGS_SECTION_TITLE_LINE_HEIGHT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p::text())
                    .child(self.voice_text("Dictation", "音声入力")),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(crate::settings_view::SETTINGS_ROW_PADDING_X))
                    .rounded(px(crate::settings_view::SETTINGS_CARD_RADIUS))
                    .border_1()
                    .border_color(p::card_border_alpha(0.35))
                    .bg(p::card_bg())
                    .text_size(px(crate::settings_view::SETTINGS_ROW_TITLE_SIZE))
                    .child(self.connection_settings(cx))
                    .child(
                        div()
                            .pt(px(10.))
                            .border_t_1()
                            .border_color(p::card_border_alpha(0.3))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(crate::settings_view::SETTINGS_ROW_TITLE_SIZE))
                                    .line_height(px(
                                        crate::settings_view::SETTINGS_ROW_TITLE_LINE_HEIGHT,
                                    ))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(self.voice_text("Spoken language", "話す言語")),
                            )
                            .child(
                                div()
                                    .text_size(px(crate::settings_view::SETTINGS_DESCRIPTION_SIZE))
                                    .line_height(px(
                                        crate::settings_view::SETTINGS_DESCRIPTION_LINE_HEIGHT,
                                    ))
                                    .text_color(p::muted())
                                    .child(self.voice_text(
                                        "Automatic follows your Mac’s preferred languages.",
                                        "「自動」を選ぶと、Mac の優先言語を使います。",
                                    )),
                            ),
                    )
                    .child(
                        div().flex().flex_wrap().gap(px(6.)).children(
                            std::iter::once((
                                String::new(),
                                self.voice_text("Automatic", "自動").to_owned(),
                            ))
                            .chain(self.dictation_languages())
                            .map(|(code, label)| {
                                let active = chosen.unwrap_or("") == code;
                                let control = format!("dictation.language:{code}");
                                self.laid_out_for(
                                    vec![control],
                                    div()
                                        .id(SharedString::from(format!(
                                            "dictation-language-{code}"
                                        )))
                                        .h(px(crate::settings_view::SETTINGS_BUTTON_HEIGHT))
                                        .px(px(9.))
                                        .flex()
                                        .items_center()
                                        .rounded(px(6.))
                                        .border_1()
                                        .border_color(if active {
                                            p::blue()
                                        } else {
                                            p::card_border()
                                        })
                                        .text_size(px(
                                            crate::settings_view::SETTINGS_CONTROL_TEXT_SIZE,
                                        ))
                                        .when(active, |chip| chip.font_weight(FontWeight::MEDIUM))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(p::hover()))
                                        .on_click(cx.listener(move |shell, _, _, cx| {
                                            shell.set_dictation_language(&code, cx);
                                        }))
                                        .child(label),
                                )
                            }),
                        ),
                    ),
            )
            .into_any_element()
    }
}

/// The parts of a dictation notice, decided apart from how it is drawn.
pub(super) struct NoticeContent {
    icon: &'static str,
    tone: gpui::Rgba,
    pub(super) title: String,
    pub(super) detail: Option<String>,
    pub(super) action: Option<&'static str>,
}

#[derive(Clone, Copy)]
enum ConnectionAction {
    Local,
    Remote,
    Clear,
    Test,
    Save,
}

impl ChroShell {
    fn sync_connection(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(control) = ShellHost::dictation(cx) else {
            return;
        };
        let prefs = control.preferences();
        if !force
            && self
                .dictation
                .connection
                .as_ref()
                .is_some_and(|f| f.draft.saved == prefs)
        {
            return;
        }
        let input = |placeholder: &'static str, masked: bool, url: bool, cx: &mut Context<Self>| {
            let shell = cx.weak_entity();
            let field = crate::input_chrome::build_text_input(cx, placeholder);
            field.update(cx, |input, _| {
                input.set_compact(true);
                input.set_masked(masked);
                input.set_on_change(move |value, _, cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        shell.connection_changed(url.then_some(value), cx)
                    });
                });
            });
            field
        };
        let form = self.dictation.connection.get_or_insert_with(|| Form {
            draft: Default::default(),
            url: input("", false, true, cx),
            key: input("", true, false, cx),
            model: input("whisper-1", false, false, cx),
        });
        form.draft.load(prefs);
        let (url, model) = match &form.draft.saved.endpoint {
            Endpoint::Remote { url, model, .. } => (url.clone(), model.clone().unwrap_or_default()),
            Endpoint::OnDevice => Default::default(),
        };
        form.url
            .update(cx, |field, cx| field.set_content(url.clone(), cx));
        form.model
            .update(cx, |field, cx| field.set_content(model, cx));
        self.connection_changed(Some(&url), cx);
    }

    fn connection_changed(&mut self, url: Option<&str>, cx: &mut Context<Self>) {
        let saved = self.voice_text(
            "Saved (leave blank to keep)",
            "保存済み（空欄のままなら変更しません）",
        );
        let Some(form) = self.dictation.connection.as_mut() else {
            return;
        };
        form.draft.changed();
        if let Some(url) = url {
            form.draft.clear = false;
            form.key.update(cx, |field, cx| {
                field.set_content("", cx);
                field.set_placeholder(
                    if form.draft.saved.saved_key(url) {
                        saved
                    } else {
                        ""
                    },
                    cx,
                );
            });
        }
        cx.notify();
    }

    fn connection_action(&mut self, action: ConnectionAction, cx: &mut Context<Self>) {
        let Some(host) = ShellHost::dictation(cx) else {
            return;
        };
        let Some(form) = self.dictation.connection.as_mut() else {
            return;
        };
        let draft = &mut form.draft;
        if draft.saved.env_override_url.is_some() || matches!(draft.status, Status::Saving) {
            return;
        }
        let url = form.url.read(cx).content().trim().to_owned();
        let model = form.model.read(cx).content().trim().to_owned();
        let model = (!model.is_empty()).then_some(model);
        let update = draft.key_update(form.key.read(cx).content());
        draft.changed();
        cx.notify();
        let save = match action {
            ConnectionAction::Remote => {
                draft.remote = true;
                return;
            }
            ConnectionAction::Local => {
                if matches!(draft.saved.endpoint, Endpoint::OnDevice) {
                    draft.remote = false;
                    form.key.update(cx, |field, cx| field.set_content("", cx));
                    return;
                }
                host.save_on_device()
            }
            ConnectionAction::Clear => {
                draft.clear = true;
                form.key.update(cx, |field, cx| {
                    field.set_content("", cx);
                    field.set_placeholder("", cx);
                });
                return;
            }
            ConnectionAction::Test => {
                let use_saved = matches!(update, KeyUpdate::Keep) && draft.saved.saved_key(&url);
                let key = if let KeyUpdate::Replace(key) = update {
                    Some(key)
                } else {
                    None
                };
                let check = host.probe(url, model, key, use_saved);
                let generation = draft.generation;
                draft.status = Status::Checking;
                cx.spawn(async move |shell, cx| {
                    let result = check.await.map_err(|e| e.to_string());
                    let _ = shell.update(cx, |shell, cx| {
                        if let Some(form) = &mut shell.dictation.connection {
                            form.draft.checked(generation, result);
                            cx.notify();
                        }
                    });
                })
                .detach();
                return;
            }
            ConnectionAction::Save => host.save_remote(url, model, update),
        };
        draft.status = Status::Saving;
        cx.spawn(async move |shell, cx| {
            let result = save.await;
            let _ = shell.update(cx, |shell, cx| {
                if let Err(error) = result {
                    if let Some(form) = &mut shell.dictation.connection {
                        form.draft.status = Status::Failed(error.to_string());
                    }
                } else {
                    // Clear the secret even if only its value changed. Keep the
                    // generation counter so older probes cannot match a new edit.
                    shell.sync_connection(true, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn connection_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        use ConnectionAction::*;
        let form = self.dictation.connection.as_ref();
        let remote = form.is_some_and(|f| f.draft.remote);
        let t = |en, ja| self.voice_text(en, ja);
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .text_size(px(crate::settings_view::SETTINGS_DESCRIPTION_SIZE));
        let line = |id: &'static str, text: String| {
            self.accessible(
                id,
                PaintedNode::text(text.clone()),
                div().text_color(p::muted()).child(text),
            )
        };
        if let Some(form) = form {
            let draft = &form.draft;
            if draft.saved.env_override_url.is_some() {
                panel = panel.child(line(
                    "dictation.override",
                    t(
                        "Using the endpoint from CHRO_STT_URL.",
                        "環境変数 CHRO_STT_URL の接続先を使用中です。",
                    )
                    .into(),
                ));
                return self.accessible_scope("dictation", panel, cx);
            }
            if matches!(draft.status, Status::Saving) {
                return self.accessible_scope(
                    "dictation",
                    line("dictation.saving", t("Saving…", "保存中…").into()),
                    cx,
                );
            }
            if remote {
                form.url.update(cx, |input, cx| {
                    input.set_placeholder(
                        t(
                            "https://example.com/v1 or ssh://host:8791",
                            "https://example.com/v1 または ssh://host:8791",
                        ),
                        cx,
                    )
                });
            }
            let button =
                |id: &'static str, label: &'static str, action: ConnectionAction, primary: bool| {
                    let busy = matches!(action, Test) && matches!(draft.status, Status::Checking);
                    self.accessible(
                        id,
                        PaintedNode::button(label, move |shell, _, cx| {
                            shell.connection_action(action, cx)
                        })
                        .state(NodeState {
                            selected: primary && matches!(action, Local | Remote),
                            busy,
                            disabled: busy,
                            ..Default::default()
                        }),
                        native_button(
                            id,
                            label,
                            true,
                            busy,
                            if primary {
                                ui_core::ButtonVariant::Primary
                            } else {
                                ui_core::ButtonVariant::Outline
                            },
                            cx.listener(move |shell, _, _, cx| shell.connection_action(action, cx)),
                        ),
                    )
                };
            panel = panel.child(
                div()
                    .flex()
                    .gap(px(4.))
                    .child(button(
                        "dictation.local",
                        t("This Mac", "この Mac"),
                        Local,
                        !remote,
                    ))
                    .child(button(
                        "dictation.remote",
                        t("Remote server", "リモートサーバー"),
                        Remote,
                        remote,
                    )),
            );
            if remote {
                let description = t(
                    "Connect to an OpenAI-compatible transcription endpoint (http://, https://, or ssh://host:port). No 2.52 GB download required.",
                    "OpenAI 互換の文字起こしエンドポイント（http://、https://、ssh://host:port）に接続します。2.52 GB のモデルは不要です。",
                );
                panel = panel.child(line("dictation.description", description.into()));
                let url = form.url.read(cx).content();
                let saved = draft.saved.saved_key(url) && !draft.clear;
                for (id, label, field) in [
                    ("dictation.url", t("Endpoint URL", "接続先 URL"), &form.url),
                    (
                        "dictation.key",
                        t("API key (optional)", "シークレット（任意）"),
                        &form.key,
                    ),
                    (
                        "dictation.name",
                        t("Model (optional)", "モデル名（任意）"),
                        &form.model,
                    ),
                ] {
                    let secret = id == "dictation.key";
                    let focus = field.clone();
                    let edit = field.clone();
                    let value = if secret { "" } else { field.read(cx).content() };
                    let node = PaintedNode::text_input(
                        label,
                        value,
                        move |_, window, cx| window.focus(&focus.read(cx).focus_handle(), cx),
                        move |shell, value, _, cx| {
                            edit.update(cx, |field, cx| field.set_content(value.clone(), cx));
                            shell.connection_changed(
                                (id == "dictation.url").then_some(value.as_str()),
                                cx,
                            );
                        },
                    );
                    let input = self.accessible(
                        id,
                        node,
                        input_chrome(field, cx)
                            .flex_1()
                            .min_w_0()
                            .h(px(28.))
                            .flex()
                            .items_center()
                            .px(px(10.))
                            .rounded(px(7.))
                            .border_1()
                            .border_color(p::card_border())
                            .bg(p::control_knob())
                            .child(field.clone()),
                    );
                    let input = if secret {
                        self.accessible_scope("dictation.password", input, cx)
                    } else {
                        input
                    };
                    panel = panel.child(div().flex().flex_col().gap(px(4.)).child(label).child(
                        div().flex().items_center().gap(px(8.)).child(input).when(
                            secret && saved,
                            |row| {
                                row.child(button(
                                    "dictation.clear",
                                    t("Clear key", "キーを削除"),
                                    Clear,
                                    false,
                                ))
                            },
                        ),
                    ));
                }
                panel = panel.child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(button(
                            "dictation.test",
                            t("Test connection", "接続を確認"),
                            Test,
                            false,
                        ))
                        .child(button("dictation.save", t("Save", "保存"), Save, true)),
                );
                let message = match &draft.status {
                    Status::Checked(check) => {
                        let ms = check.latency_ms;
                        let mut text = if self.locale() == Locale::Ja {
                            format!("接続できました（{ms} ms）")
                        } else {
                            format!("Connected ({ms} ms)")
                        };
                        if let Some(detail) = &check.detail {
                            text.push(' ');
                            text.push_str(detail);
                        }
                        Some(text)
                    }
                    Status::Failed(error) => Some(error.clone()),
                    Status::Checking => Some(t("Testing connection…", "接続を確認中…").into()),
                    _ if draft.clear && form.key.read(cx).content().trim().is_empty() => Some(t("Save to remove the key.", "保存するとキーを削除します。").into()),
                    _ if draft.saved.remote_active => Some(t(
                        "Ready to dictate with the remote server.",
                        "リモートサーバーで音声入力を使えます。",
                    ).into()),
                    _ if matches!(draft.saved.endpoint, Endpoint::Remote { .. }) => Some(t(
                        "Remote dictation is unavailable. Check the endpoint and API key.",
                        "リモートサーバーを使えません。接続先とシークレットを確認してください。",
                    ).into()),
                    _ => None,
                };
                if let Some(text) = message {
                    panel = panel.child(line("dictation.result", text));
                }
            }
        }
        if !remote {
            panel = panel.child(self.laid_out_for(
                vec!["dictation.model".into()],
                self.dictation_notice_row(
                    self.voice_model_notice(),
                    |shell, cx| shell.voice_model_action(cx),
                    cx,
                ),
            ));
        }
        self.accessible_scope("dictation", panel, cx)
    }
}

#[cfg(test)]
mod connection_tests {
    use super::*;
    use crate::dictation_control::{DictationControlHost, Preferences, RemoteCheckResult};
    use crate::shell::{host::ManualClock, test_host::open_window};
    use std::{cell::RefCell, rc::Rc};
    use ui_core::host::HostFuture;

    #[derive(Default)]
    struct MemoryHost(RefCell<Preferences>);

    impl DictationControlHost for MemoryHost {
        fn preferences(&self) -> Preferences {
            self.0.borrow().clone()
        }
        fn probe(
            &self,
            url: String,
            _model: Option<String>,
            key: Option<String>,
            saved: bool,
        ) -> HostFuture<RemoteCheckResult> {
            assert_eq!(url, "ssh://box:8791");
            assert!(!saved && key.is_none());
            Box::pin(async {
                Ok(RemoteCheckResult {
                    latency_ms: 42,
                    detail: None,
                })
            })
        }
        fn save_on_device(&self) -> HostFuture<()> {
            self.0.replace(Preferences::default());
            Box::pin(async { Ok(()) })
        }
        fn save_remote(
            &self,
            url: String,
            model: Option<String>,
            update: KeyUpdate,
        ) -> HostFuture<()> {
            assert!(matches!(update, KeyUpdate::Keep));
            self.0.replace(Preferences {
                endpoint: Endpoint::Remote {
                    url,
                    model,
                    has_api_key: false,
                },
                remote_active: true,
                env_override_url: None,
            });
            Box::pin(async { Ok(()) })
        }
    }

    #[gpui::test]
    fn testing_a_candidate_does_not_save_it_and_switching_back_restores_local(
        cx: &mut gpui::TestAppContext,
    ) {
        let (shell, mut cx) = open_window(Rc::new(ManualClock::new()), Default::default(), cx);
        let host = Rc::new(MemoryHost::default());
        cx.update(|_, cx| {
            ShellHost::install_dictation(cx, host.clone());
            shell.update(cx, |shell, cx| {
                shell.sync_connection(false, cx);
                shell.connection_action(ConnectionAction::Remote, cx);
                let form = shell.dictation.connection.as_ref().unwrap();
                assert!(form.draft.remote);
                form.url
                    .update(cx, |field, cx| field.set_content("ssh://box:8791", cx));
                shell.connection_action(ConnectionAction::Test, cx);
                assert!(matches!(
                    shell.dictation.connection.as_ref().unwrap().draft.status,
                    Status::Checking
                ));
            });
        });
        cx.run_until_parked();
        assert_eq!(host.preferences().endpoint, Endpoint::OnDevice);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                assert!(matches!(
                    shell.dictation.connection.as_ref().unwrap().draft.status,
                    Status::Checked(_)
                ));
                shell.connection_action(ConnectionAction::Save, cx);
            })
        });
        cx.run_until_parked();
        assert!(host.preferences().remote_active);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.connection_action(ConnectionAction::Local, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(host.preferences().endpoint, Endpoint::OnDevice);
        cx.update(|_, cx| {
            assert!(
                !shell
                    .read(cx)
                    .dictation
                    .connection
                    .as_ref()
                    .unwrap()
                    .draft
                    .remote
            )
        });
    }
}
