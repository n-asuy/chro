//! Shell lifecycle, backend-feed reconciliation, and cross-surface commands.

use super::*;
use crate::motion::tailwind_ease_out;
use domain_rules::queue::ComposerSubmitIntent;

impl ChroShell {
    pub(super) fn locale(&self) -> Locale {
        self.locale
    }

    pub(super) fn text(&self, key: T) -> &'static str {
        self.locale().original_text(key)
    }

    pub(super) fn text_with(&self, key: T, replacements: &[(&str, &str)]) -> String {
        let mut message = self.text(key).to_owned();
        for (name, value) in replacements {
            message = message.replace(&format!("{{{name}}}"), value);
        }
        message
    }

    pub(super) fn configure_palette_input(
        input: &Entity<TextInput>,
        shell: WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) {
        let change_target = shell.clone();
        input.update(cx, |input, _cx| {
            input.set_bare(true);
            input.set_on_change(move |query, _window, cx| {
                let query = query.to_string();
                let _ = change_target.update(cx, |shell, cx| {
                    shell.workspace.command_palette.set_query(query);
                    shell.schedule_palette_preview(cx);
                    cx.notify();
                });
            });
            input.set_on_submit(move |_query, window, cx| {
                let _ = shell.update(cx, |shell, cx| shell.activate_palette_selection(window, cx));
            });
        });
    }

    pub(super) fn configure_file_search_input(
        input: &Entity<TextInput>,
        shell: WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) {
        let change_target = shell.clone();
        input.update(cx, |input, _cx| {
            input.set_bare(true);
            input.set_on_change(move |query, _window, cx| {
                let query = query.to_string();
                let _ = change_target
                    .update(cx, |shell, cx| shell.file_search_query_changed(query, cx));
            });
            // Enter reaches the input as its submit action, never as a key
            // event, so choosing the selected suggestion happens here.
            input.set_on_submit(move |query, _window, cx| {
                let query = query.to_string();
                let _ = shell.update(cx, |shell, cx| {
                    let Some(next) = shell.selected_file_search_completion(&query, cx) else {
                        shell.commit_file_search_history(&query);
                        shell.run_file_search(query, cx);
                        return;
                    };
                    // The input is still handling its submit; write its text
                    // once that returns.
                    let input = shell.file_search_input.clone();
                    let target = cx.weak_entity();
                    cx.defer(move |cx| {
                        input.update(cx, |input, cx| input.set_content(next.clone(), cx));
                        let _ = target
                            .update(cx, |shell, cx| shell.file_search_query_changed(next, cx));
                    });
                });
            });
        });
    }

    pub(super) fn ensure_search_focus_notifications(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = self.file_search_input.read(cx).focus_handle();
        if self.observed_search_focus.as_ref() == Some(&focus) {
            return;
        }
        self.search_focus_subscriptions = vec![
            cx.on_focus(&focus, window, |_shell, _window, cx| cx.notify()),
            cx.on_focus_out(&focus, window, |_shell, _event, _window, cx| cx.notify()),
        ];
        self.observed_search_focus = Some(focus);
    }

    fn build_overview_project_search_input(
        locale: Locale,
        this: WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let overview_project_search_input =
            crate::input_chrome::build_text_input(cx, locale.original_text(T::HomeSwitchProject));
        {
            let change_target = this.clone();
            let submit_target = this.clone();
            overview_project_search_input.update(cx, |input, _cx| {
                input.set_bare(true);
                input.set_on_change(move |query, _window, cx| {
                    let query = query.to_string();
                    let _ = change_target.update(cx, |shell, cx| {
                        shell.overview_project_switcher_query = query;
                        shell.overview_project_switcher_active_index = 0;
                        cx.notify();
                    });
                });
                input.set_on_submit(move |_query, _window, cx| {
                    let _ = submit_target.update(cx, |shell, cx| {
                        shell.activate_overview_project_switcher_selection(cx)
                    });
                });
            });
        }
        overview_project_search_input
    }

    pub(super) fn refresh_localized_inputs(&mut self, cx: &mut Context<Self>) {
        let locale = self.locale();
        self.sidebar_search.input.update(cx, |input, cx| {
            input.set_placeholder(locale.original_text(T::SidebarSearch), cx)
        });
        self.archive_search_input.update(cx, |input, cx| {
            input.set_placeholder(locale.original_text(T::ComposerSearchPlaceholder), cx)
        });
        let overview_query = self
            .overview_project_search_input
            .read(cx)
            .content()
            .to_owned();
        self.overview_project_search_input =
            Self::build_overview_project_search_input(locale, cx.weak_entity(), cx);
        if !overview_query.is_empty() {
            self.overview_project_search_input.update(cx, |input, cx| {
                input.set_content(overview_query, cx);
            });
        }
        for composer in self.composers.values() {
            composer.update(cx, |input, cx| {
                input.set_placeholder(locale.original_text(T::InputPlaceholder), cx)
            });
        }
        let palette_query = self.palette_input.read(cx).content().to_owned();
        let palette_input = crate::input_chrome::build_text_input(
            cx,
            locale.original_text(T::CommandPalettePlaceholder),
        );
        Self::configure_palette_input(&palette_input, cx.weak_entity(), cx);
        if !palette_query.is_empty() {
            palette_input.update(cx, |input, cx| input.set_content(palette_query, cx));
        }
        self.palette_input = palette_input;

        let file_query = self.file_search_input.read(cx).content().to_owned();
        let file_search_input = crate::input_chrome::build_text_input(
            cx,
            locale.original_text(T::ComposerSearchPlaceholder),
        );
        Self::configure_file_search_input(&file_search_input, cx.weak_entity(), cx);
        if !file_query.is_empty() {
            file_search_input.update(cx, |input, cx| input.set_content(file_query, cx));
        }
        self.file_search_input = file_search_input;

        self.feedback_input.update(cx, |input, cx| {
            input.set_placeholder(locale.original_text(T::FeedbackComposePlaceholder), cx)
        });
        self.settings_state
            .pi_api_key_input
            .update(cx, |input, cx| {
                input.set_placeholder(locale.original_text(T::PiApiKeyValuePlaceholder), cx)
            });
        self.settings_state
            .pi_custom_provider_input
            .update(cx, |input, cx| {
                input.set_placeholder(locale.original_text(T::PiApiKeyProviderPlaceholder), cx)
            });

        let branch_tabs = self
            .branch_search_inputs
            .keys()
            .copied()
            .collect::<Vec<_>>();
        for tab_id in branch_tabs {
            let input = Self::build_branch_search(
                tab_id,
                cx.weak_entity(),
                locale.original_text(T::BranchSelectorSearchPlaceholder),
                cx,
            );
            if let Some(query) = self
                .execution_options
                .get(&tab_id)
                .map(|state| state.branch_query.clone())
                .filter(|query| !query.is_empty())
            {
                input.update(cx, |input, cx| input.set_content(query, cx));
            }
            self.branch_search_inputs.insert(tab_id, input);
        }

        let model_tabs = self
            .runtime_model_search_inputs
            .keys()
            .copied()
            .collect::<Vec<_>>();
        for tab_id in model_tabs {
            let input = Self::build_runtime_model_search(
                tab_id,
                cx.weak_entity(),
                locale.original_text(T::ModelSelectorSearchPlaceholder),
                cx,
            );
            if let Some(query) = self
                .runtime_model_queries
                .get(&tab_id)
                .cloned()
                .filter(|query| !query.is_empty())
            {
                input.update(cx, |input, cx| input.set_content(query, cx));
            }
            self.runtime_model_search_inputs.insert(tab_id, input);
        }

        for terminal in self.terminal_sessions.values() {
            terminal.update(cx, |terminal, cx| terminal.set_locale(locale, cx));
        }
    }

    pub(crate) fn new(
        cx: &mut Context<Self>,
        window: &mut Window,
        palette_input: Entity<TextInput>,
        host: Rc<dyn ui_core::host::Host>,
        surface_mount: Rc<dyn browser_view::SurfaceMount>,
        options: ShellOptions,
    ) -> Self {
        let ShellOptions {
            stored_workspace_ui,
            stored_beta_features,
            stored_edge_preferences,
            crash_report_location,
            terminal_snapshot_directory,
            performance,
            canonical_path,
            e2e,
            edge_platform,
            app_settings,
            metrics,
            previous_panic_report,
            window_id,
            initial_workspace_path,
            initial_route_path,
        } = options;
        // Backend calls made from shared UI run on this thread, against the
        // host clock; backend images load through the host transport.
        crate::services::rt::install_on_thread(crate::services::rt::DriverRuntime::new(
            Rc::new(ForegroundSpawner(cx.foreground_executor().clone())),
            host.clone(),
        ));
        crate::user_images::install_transport(host.clone(), cx);
        let mut workspace = crate::render::workspace_factory::create_initial_workspace(
            initial_workspace_path.as_deref(),
        );
        if metrics.is_enabled() {
            metrics.mark("workspace_ui_load_started_ms");
        }
        let workspace_load = persistence::load_workspace_ui(stored_workspace_ui);
        let workspace_ui_writer =
            persistence::WorkspaceUiWriter::shared(host.clone(), &workspace_load, cx);
        let beta =
            crate::beta_features::BetaSwitches::shared(host.clone(), stored_beta_features, cx);
        let edge_preferences =
            crate::edge::SharedPreferences::install(host.clone(), stored_edge_preferences, cx)
                .read(Clone::clone);
        let settings_document = crate::stored_document::StoredDocument::new(
            host.clone(),
            SETTINGS_KEY,
            app_settings.clone(),
            None,
            encode_settings,
            cx.foreground_executor().clone(),
        );
        let settings_document = conversation::CapturePrivacy::install(cx, settings_document);
        if metrics.is_enabled() {
            metrics.mark("workspace_ui_load_finished_ms");
        }
        let original_workspace_ui_migration_pending = workspace_load.can_import_original_ui_state;
        let workspace_ui = if window_id == crate::edge::WINDOW_ID {
            WorkspaceUiState::default()
        } else {
            workspace_load.state
        };
        let recovery_notices = [
            app_settings.recovery_notice.clone(),
            workspace_load.recovery_notice,
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let startup_toast = (!recovery_notices.is_empty()).then(|| ShellToast {
            generation: 1,
            title: recovery_notices.join("\n"),
            warning: true,
            description: None,
            action: None,
        });
        let startup_toast_generation = u64::from(startup_toast.is_some());
        let project_persistence_key = workspace
            .active_project()
            .map(|project| project.root.to_string_lossy().into_owned())
            .unwrap_or_else(|| "general".into());
        if let Some(layout) = workspace_ui.layouts.get(&project_persistence_key) {
            workspace.layout = layout.clone();
        }
        workspace.chrome = workspace_ui.chrome.clone();
        if metrics.is_enabled() {
            metrics.mark("workspace_local_layout_restored_ms");
        }

        let this = cx.weak_entity();
        let composers = workspace
            .layout
            .tabs()
            .into_iter()
            .filter(|tab| matches!(tab.kind, TabKind::Overview | TabKind::Session { .. }))
            .map(|tab| {
                (
                    tab.id,
                    Self::build_composer(tab.id, this.clone(), host.clone(), Locale::En, cx),
                )
            })
            .collect();
        let terminal_sessions = workspace
            .layout
            .tabs()
            .into_iter()
            .filter_map(|tab| match &tab.kind {
                TabKind::Terminal { terminal_id, cwd } => Some((
                    *terminal_id,
                    Self::build_terminal_session(
                        host.clone(),
                        terminal_snapshot_directory.as_deref(),
                        *terminal_id,
                        cwd,
                        &app_settings.shell,
                        Locale::En,
                        cx,
                    ),
                )),
                _ => None,
            })
            .collect();
        Self::configure_palette_input(&palette_input, this.clone(), cx);

        let archive_search_input = crate::input_chrome::build_text_input(
            cx,
            Locale::En.original_text(T::ComposerSearchPlaceholder),
        );
        {
            let change_target = this.clone();
            let submit_target = this.clone();
            archive_search_input.update(cx, |input, _cx| {
                input.set_bare(true);
                input.set_on_change(move |query, _window, cx| {
                    let _ = change_target.update(cx, |shell, cx| {
                        shell.search_archive(query.to_string(), cx);
                    });
                });
                input.set_on_submit(move |_query, _window, cx| {
                    let _ = submit_target
                        .update(cx, |shell, cx| shell.restore_selected_archived_session(cx));
                });
            });
        }

        let overview_project_search_input =
            Self::build_overview_project_search_input(Locale::En, this.clone(), cx);

        let feedback_input =
            PromptInput::build(cx, Locale::En.original_text(T::FeedbackComposePlaceholder));
        {
            let change_target = this.clone();
            let submit_target = this.clone();
            feedback_input.update(cx, |input, cx| {
                input.set_element_id("feedback-message", cx);
                input.set_submit_on_control_enter(true, cx);
                input.set_on_submit(move |value, _window, cx| {
                    let message = value.to_string();
                    let _ = submit_target
                        .update(cx, |shell, cx| shell.submit_feedback_message(message, cx));
                });
                input.set_min_height(104.0, cx);
                input.set_max_height(180.0, cx);
                input.set_on_document_change(move |_text, _atoms, _cursor, _window, cx| {
                    let _ = change_target.update(cx, |_shell, cx| cx.notify());
                });
            });
        }

        let file_search_input = crate::input_chrome::build_text_input(cx, FILE_SEARCH_PLACEHOLDER);
        Self::configure_file_search_input(&file_search_input, this.clone(), cx);

        let skills_search_input = crate::input_chrome::build_text_input(cx, "Search skills");
        {
            let change_target = this.clone();
            skills_search_input.update(cx, |input, _cx| {
                input.set_bare(true);
                input.set_on_change(move |_query, _window, cx| {
                    let _ = change_target.update(cx, |_shell, cx| cx.notify());
                });
            });
        }

        let mobile_address_input = crate::input_chrome::build_text_input(
            cx,
            Locale::En.original_text(T::MobileCustomAddressPlaceholder),
        );
        {
            let change_target = this.clone();
            mobile_address_input.update(cx, |input, _cx| {
                input.set_on_change(move |_text, _window, cx| {
                    let _ = change_target.update(cx, |_shell, cx| cx.notify());
                });
                let submit_target = this.clone();
                input.set_on_submit(move |_text, _window, cx| {
                    let _ = submit_target.update(cx, |shell, cx| {
                        if shell.settings_state.mobile_address_dialog {
                            shell.add_mobile_address(cx);
                        }
                    });
                });
            });
        }
        let mcp_editor = PromptInput::build(cx, "{}");
        {
            let change_target = this.clone();
            mcp_editor.update(cx, |input, cx| {
                input.set_json_editor(cx);
                input.set_editor_presentation(
                    true,
                    crate::settings_view::SETTINGS_CONTROL_TEXT_SIZE,
                    18.0,
                    cx,
                );
                input.set_element_id("mcp-json-editor", cx);
                input.set_on_change(move |content, _window, cx| {
                    let content = content.to_string();
                    let _ = change_target.update(cx, |shell, cx| {
                        shell.on_mcp_editor_change(&content, cx);
                    });
                });
            });
        }

        let pi_custom_provider_input =
            PromptInput::build(cx, Locale::En.original_text(T::PiApiKeyProviderPlaceholder));
        {
            let change_target = this.clone();
            pi_custom_provider_input.update(cx, |input, cx| {
                input.set_single_line(true);
                input.set_submit_on_plain_enter(true);
                input.set_editor_presentation(
                    false,
                    crate::settings_view::SETTINGS_CONTROL_TEXT_SIZE,
                    18.0,
                    cx,
                );
                input.set_max_height(32.0, cx);
                input.set_element_id("pi-custom-provider", cx);
                input.set_on_change(move |provider, _window, cx| {
                    let provider = provider.to_string();
                    let _ = change_target.update(cx, |shell, cx| {
                        shell.settings_state.pi_credentials_panel.custom_provider = provider;
                        if !matches!(
                            shell.settings_state.pi_credentials_panel.mutation,
                            PiCredentialMutationState::Saving(_)
                                | PiCredentialMutationState::Deleting(_)
                        ) {
                            shell.settings_state.pi_credentials_panel.mutation =
                                PiCredentialMutationState::Idle;
                        }
                        cx.notify();
                    });
                });
            });
        }

        let pi_api_key_input =
            PromptInput::build(cx, Locale::En.original_text(T::PiApiKeyValuePlaceholder));
        {
            let submit_target = this.clone();
            pi_api_key_input.update(cx, |input, cx| {
                input.set_single_line(true);
                input.set_submit_on_plain_enter(true);
                input.set_masked(true, cx);
                input.set_editor_presentation(
                    false,
                    crate::settings_view::SETTINGS_CONTROL_TEXT_SIZE,
                    18.0,
                    cx,
                );
                input.set_max_height(32.0, cx);
                input.set_element_id("pi-api-key", cx);
                input.set_on_submit(move |_key, _window, cx| {
                    let _ = submit_target.update(cx, |shell, cx| shell.save_pi_api_key(cx));
                });
            });
        }

        let merge_commit_template_input = PromptInput::build(cx, DEFAULT_MERGE_COMMIT_TEMPLATE);
        {
            let change_target = this.clone();
            merge_commit_template_input.update(cx, |input, cx| {
                input.set_editor_presentation(
                    false,
                    crate::settings_view::SETTINGS_CONTROL_TEXT_SIZE,
                    18.0,
                    cx,
                );
                input.set_min_height(72.0, cx);
                input.set_max_height(180.0, cx);
                input.set_element_id("merge-commit-template", cx);
                input.set_on_change(move |template, _window, cx| {
                    let template = template.to_string();
                    let _ = change_target.update(cx, |shell, cx| {
                        shell.settings_state.merge_settings_panel.dirty =
                            template != shell.settings_state.merge_settings_panel.initial_template;
                        if !matches!(
                            shell.settings_state.merge_settings_panel.save,
                            MergeSettingsSaveState::Saving
                        ) {
                            shell.settings_state.merge_settings_panel.save =
                                MergeSettingsSaveState::Idle;
                        }
                        cx.notify();
                    });
                });
            });
        }
        let merge_template_focus = merge_commit_template_input.read(cx).focus_handle();
        let merge_template_focus_subscription = cx.on_focus_out(
            &merge_template_focus,
            window,
            |shell, _event, _window, cx| {
                if shell.settings_state.merge_settings_panel.dirty {
                    shell.save_merge_settings(cx);
                }
            },
        );

        // A closed overlay, a pruned entity or a rebuilt pane can leave the
        // window with a focused id that no longer exists in the element tree.
        // Nothing is dispatched in that state, so macOS beeps at every key.
        let focus_recovery_subscription = cx.on_focus_lost(window, |shell, _window, cx| {
            Self::defer_focus(
                cx.weak_entity(),
                shell.window_handle,
                Self::recover_lost_focus,
                cx,
            );
        });

        let appearance_subscription = cx.observe_window_appearance(window, |shell, window, cx| {
            let dark = shell.effective_dark(window);
            p::apply_appearance(dark, cx);
            cx.notify();
        });
        // The title bar's switch-to-edge glyph points at the side the edge
        // window stores; another window moving the edge repaints this one.
        let edge_preferences_subscription =
            cx.observe_global::<crate::edge::SharedPreferences>(|_, cx| cx.notify());
        let bounds_subscription = cx.observe_window_bounds(window, |shell, _window, cx| {
            if shell.sidebar_preview_visible.is_some() {
                shell.dismiss_sidebar_preview();
                cx.notify();
            }
        });
        let activation_subscription = cx.observe_window_activation(window, |shell, window, cx| {
            let active = window.is_window_active();
            let became_active = active && !shell.window_active;
            shell.window_active = active;
            shell
                .host
                .developer_event("ui.visibility", serde_json::json!({ "visible": active }));
            if !shell.is_edge() {
                shell.lifecycle(ui_core::host::Lifecycle::WindowActive(active), cx);
            }
            if became_active {
                shell.ensure_feature_flags_loaded(true, cx);
                crate::motion::sync_with_system(cx);
                shell.probe_cli_registration(None, cx);
                if shell.cli_status_menu_open {
                    shell.probe_agent_skill(false, cx);
                }
                if shell.agents_settings_visible() {
                    shell.api.request_cli_status();
                }
            }
            if became_active && shell.settings_state.onboarding.open {
                match shell.settings_state.onboarding.step {
                    crate::onboarding::OnboardingStep::Agent => {
                        shell.api.request_executor_install_status();
                    }
                    // The registration was re-probed above; a change made
                    // from a terminal shows without a refresh.
                    crate::onboarding::OnboardingStep::Capabilities => {
                        shell.probe_agent_skill(false, cx)
                    }
                    _ => {}
                }
            }
            shell.refresh_tray(cx);
            cx.notify();
        });
        let window_active = window.is_window_active();
        let window_handle = window.window_handle();
        // A new window opens with nothing focused, which leaves the first
        // keystroke undeliverable until the user clicks an input.
        Self::defer_focus(this.clone(), window_handle, Self::restore_focus, cx);
        let mut host_events = host.events();
        let host_events = cx.spawn_in(window, async move |shell, cx| {
            while let Some(event) = host_events.next().await {
                let event = match event {
                    Ok(event) => event,
                    Err(error) => {
                        tracing::error!(%error, "host events unavailable");
                        break;
                    }
                };
                let result = cx.update(|window, app| {
                    shell.update(app, |shell, cx| shell.on_host_event(event, window, cx))
                });
                if result.is_err() {
                    break;
                }
            }
        });

        let model_change_subscription = cx.observe_self(|shell, cx| {
            shell.root_work.changed();
            cx.emit(regions::RegionInvalidation {
                all: true,
                regions: HashSet::new(),
            });
        });
        let sessions = cx.new(|_| session::SessionStore::new(canonical_path));
        let workspace_store = cx.new(|_| WorkspaceStore::default());
        let documents = cx.new(|_| DocumentStore::default());
        let settings = cx.new(|_| settings::SettingsStore::default());
        let agents = cx.new(|_| settings::AgentStore::default());
        // Session views subscribe to the store themselves; the shell's own
        // preparation (accessibility, host publication) follows every change.
        let sessions_subscription =
            cx.subscribe(&sessions, |shell, _, _: &session::SessionChanges, _| {
                shell.root_work.changed();
            });
        let workspace_subscription =
            cx.subscribe(&workspace_store, |shell, _, _: &WorkspaceChanges, _| {
                shell.root_work.changed();
            });
        let documents_subscription =
            cx.subscribe(&documents, |shell, _, _: &DocumentChanges, _| {
                shell.root_work.changed();
            });
        let settings_subscription =
            cx.subscribe(&settings, |shell, _, _: &settings::SettingsChanges, _| {
                shell.root_work.changed();
            });
        let agents_subscription =
            cx.subscribe(&agents, |shell, _, _: &settings::AgentChanges, _| {
                shell.root_work.changed();
            });
        let (api, feed) =
            SharedApiState::with_launch_metrics(metrics.is_enabled().then(|| metrics.clone()));
        api.request_appearance_config();
        api.request_editor_config();
        api.request_preferences();
        api.request_notification_config();

        let probe_shell = this.clone();
        cx.defer(move |cx| {
            let _ = probe_shell.update(cx, |shell, cx| shell.probe_cli_registration(None, cx));
        });
        let flags_shell = this.clone();
        cx.defer(move |cx| {
            let _ = flags_shell.update(cx, |shell, cx| {
                shell.ensure_feature_flags_loaded(false, cx);
            });
        });
        Self {
            region_views: RefCell::default(),
            root_work: Default::default(),
            workspace,
            hydration: HydrationState::ShellOnly,
            api,
            updater: crate::updater::UpdaterState::new(
                host.capabilities()
                    .contains(&ui_core::host::Capability::Update),
            ),
            host,
            surface_mount,
            edge_platform,
            _host_events: host_events,
            services_started: false,
            window_closed: false,
            backend_ready: false,
            backend_drivers: None,
            pending_deep_links: VecDeque::new(),
            settings_state: settings::SettingsState {
                plugins: Default::default(),
                agent_launch: Default::default(),
                app_settings,
                project_picker: Default::default(),
                settings_section: crate::settings_view::SettingsSection::General,
                settings_modal_open: false,
                settings_focus: cx.focus_handle(),
                settings_menu_open: None,
                settings_narrow: RefCell::new(HashMap::new()),
                settings_menu_escape_guard: None,
                onboarding: crate::onboarding::OnboardingState::default(),
                mobile_panel: Default::default(),
                mobile_address_input,
                mobile_address_menu: false,
                mobile_address_dialog: false,
                mobile_clock_running: false,
                mcp_panel: McpPanelState::default(),
                mcp_editor,
                pi_credentials_panel: PiCredentialsPanelState::default(),
                pi_custom_provider_input,
                pi_api_key_input,
                merge_settings_panel: MergeSettingsPanelState::default(),
                merge_commit_template_input,
                worktree_diagnostics_panel: WorktreeDiagnosticsPanelState::default(),
                feature_flags_panel: FeatureFlagsPanelState::default(),
            },
            edge: crate::edge::State::new(ShellHost::clock(cx), edge_preferences),
            edge_driver: None,
            this: cx.weak_entity(),
            clock: ShellHost::clock(cx),
            task_notification_tracker: TaskNotificationTracker::default(),
            task_notification_epoch: 0,
            attention: ui_core::host::AttentionStatus::Waiting,
            window_active,
            last_recorded_route: None,
            window_id,
            window_handle,
            initial_workspace_path,
            initial_route_path,
            initial_route_project_applied: false,
            navigation_landing: false,
            accessibility: std::sync::Arc::new(
                crate::accessibility::AccessibilitySnapshot::initial_root(),
            ),
            accessibility_focus_control: None,
            painted_accessibility: Default::default(),
            composers,
            dictation: crate::dictation_flow::State::default(),
            composer_drafts: HashMap::new(),
            focus_bar: None,
            composer_popovers: HashMap::new(),
            skills_panel: SkillsPanelState::default(),
            skills_search_input,
            galleries: HashMap::new(),
            gallery_grid_layouts: HashMap::new(),
            gallery_video_thumbnails: HashMap::new(),
            gallery_list_states: RefCell::new(HashMap::new()),
            gallery_tile_focus_handles: RefCell::new(HashMap::new()),
            image_uploads: HashMap::new(),
            workspace_store,
            review_commit_inputs: HashMap::new(),
            commit_message_generations: HashMap::new(),
            source_control_all_scopes: HashMap::new(),
            source_control_tree_mode: false,
            source_control_lists: RefCell::new(HashMap::new()),
            changed_file_trees: Default::default(),
            file_tree_rows_cache: Default::default(),
            documents,
            file_editor_sessions: HashMap::new(),
            file_editor_preview: HashSet::new(),
            file_html_initialized: HashSet::new(),
            pane_maximized: false,
            polish_state: polish::PolishState::default(),
            file_editor_finds: HashMap::new(),
            file_views: file::FileViewState::default(),
            knowledge_views: file::KnowledgeViewState::default(),
            pending_cbase_new_notes: HashMap::new(),
            file_title_focus_out_subscriptions: HashMap::new(),
            file_media_viewers: HashMap::new(),
            file_image_states: HashMap::new(),
            file_native_views: RefCell::new(HashMap::new()),
            last_active_file_resource: None,
            pending_file_changes: HashSet::new(),
            codemirror_edit_origin: None,
            last_used_composer_tab: None,
            file_codemirror_sessions: HashMap::new(),
            #[cfg(not(target_arch = "wasm32"))]
            file_native_editors: HashMap::new(),
            file_excalidraw_sessions: HashMap::new(),
            pending_excalidraw_asset_uploads: HashMap::new(),
            browser_sessions: HashMap::new(),
            terminal_sessions,
            pending_codemirror_find_requests: HashSet::new(),
            current_dark: false,
            file_document_list_states: RefCell::new(HashMap::new()),
            file_search_input,
            file_search_match_case: false,
            file_search_sort: SearchSort::default(),
            file_search_sort_menu_open: false,
            review_target_menu: None,
            review_target_search: None,
            review_target_query: String::new(),
            review_target_press_dismissed: false,
            file_search_debounce_generation: 0,
            file_search_suggestion_debounce_generation: 0,
            file_search_selected_suggestion: None,
            file_search_suggestion_scroll: ScrollHandle::new(),
            file_search_dismissed_suggestion_query: None,
            file_search_collapsed: HashSet::new(),
            file_search_history: Vec::new(),
            file_reveal_lines: RefCell::new(HashMap::new()),
            file_reveal_columns: RefCell::new(HashMap::new()),
            file_tree_expanded: HashMap::new(),
            file_tree_selected: None,
            file_tree_keyboard_focus: None,
            file_tree_selected_paths: HashMap::new(),
            file_tree_selection_anchor: None,
            pending_file_tree_reveal: None,
            file_tree_list_states: RefCell::new(HashMap::new()),
            file_tree_reveals: RefCell::default(),
            pending_tab_focus: None,
            file_tree_focus: cx.focus_handle(),
            right_panel_segment_focus: cx.focus_handle().tab_stop(true),
            capture_panel_open: false,
            right_panel_focused_index: 0,
            file_tree_typeahead: String::new(),
            file_tree_typeahead_at: None,
            file_tree_context_menu: None,
            pending_file_delete: None,
            pending_file_move: None,
            pending_file_rename: None,
            pending_created_entry_rename: None,
            file_tree_rename_blur: None,
            file_tree_run_all: HashSet::new(),
            file_tree_scope_menu: None,
            file_tree_scope_press_dismissed: false,
            file_tree_changed_paths: HashMap::new(),
            file_tree_held_scope: Cell::new(None),
            file_tree_attached_roots: HashMap::new(),
            file_tree_collapsed_roots: HashSet::new(),
            file_tree_active_file: None,
            file_tree_drag_hover: None,
            pending_workspace_file_operations: HashMap::new(),
            expanded_diff_files: HashSet::new(),
            unified_diff_scopes: HashSet::new(),
            diff_render_cache: RefCell::new(crate::diff_model::DiffCache::default()),
            expanded_diff_context: HashSet::new(),
            diff_line_list_states: RefCell::new(HashMap::new()),
            review_drafts: review_comments::ReviewDrafts::default(),
            review_selection: None,
            review_composer: None,
            review_tray_collapsed: HashSet::new(),
            review_panel_focus: cx.focus_handle(),
            diff_list_states: RefCell::new(HashMap::new()),
            diff_reveal: None,
            diff_reveal_sequence: 0,
            diff_reveal_started_token: 0,
            toast: startup_toast,
            toast_generation: startup_toast_generation,
            render_failure: None,
            render_error_count: 0,
            #[cfg(debug_assertions)]
            e2e_render_panic_pending: e2e.render_panic,
            e2e_native_editor_fallback: e2e.native_editor_fallback,
            canonical_path,
            previous_panic_report,
            pending_destructive_action: None,
            confirmation_focus: ConfirmationButton::Cancel,
            merge_success_generations: HashMap::new(),
            composer_tools_menu: None,
            conflict_menu: None,
            conflict_files_expanded: HashSet::new(),
            references_popover: None,
            cli_status_menu_open: false,
            cli_status_anchor: Default::default(),
            cli_registration: crate::agent_status::NativeState::empty(),
            agent_skill: crate::agent_status::NativeState::empty(),
            cli_install_copied_until: None,
            release_notes_open: false,
            title_bar_more_open: false,
            title_bar_lane: Default::default(),
            open_in_app: crate::open_in::OpenInAppId::default(),
            feedback_popover_open: false,
            feedback_category: None,
            feedback_input,
            feedback_sending: false,
            feedback_error: None,
            feedback_include_diagnostics: false,
            session_profile_overrides: HashMap::new(),
            runtime_menu: None,
            runtime_model_queries: HashMap::new(),
            composer_setting_search_inputs: HashMap::new(),
            runtime_model_search_inputs: HashMap::new(),
            runtime_menu_scroll: ScrollHandle::new(),
            runtime_menu_reveal_active: Cell::new(false),
            cloud: Default::default(),
            remote_hosts: Default::default(),
            resident: Default::default(),
            execution_options: HashMap::new(),
            branch_search_inputs: HashMap::new(),
            execution_menu: None,
            draft_ui_state: serde_json::Map::new(),
            drafts_hydrated: false,
            changed_before_draft_hydration: HashSet::new(),
            palette_input,
            archive_search_input,
            overview_project_search_input,
            conversation_model: cx.new(|_| conversation::ConversationModel::default()),
            conversation_views: conversation::ConversationViewState::default(),
            sidebar_search: sidebar::SidebarSearch::new(cx),
            sidebar_list_state: ListState::new(0, ListAlignment::Top, px(SIDEBAR_LIST_OVERDRAW)),
            sidebar_row_cache: RefCell::new(Rc::new(Vec::new())),
            sidebar_session_reveal: RefCell::default(),
            sidebar_project_reveal: RefCell::default(),
            sidebar_follow: Cell::default(),
            sidebar_group_reveals: RefCell::default(),
            sidebar_rows_fingerprint: Cell::new(None),
            sidebar_rows_snapshot: RefCell::new(Rc::new(Vec::new())),
            sidebar_row_ancestry: RefCell::default(),
            sidebar_delegation_tree: RefCell::default(),
            sidebar_visible_tasks: session::TaskListMemo::default(),
            sidebar_sorted_tasks: session::TaskListMemo::default(),
            sessions,
            settings,
            agents,
            locale: Locale::En,
            session_ui: session::SessionUi::default(),
            session_cards: session_cards::SessionCards::default(),
            automations: automations::AutomationsUi::default(),
            issues: Default::default(),
            inbox_panel: session_cards::InboxPanelState {
                open: false,
                pager: Default::default(),
                focus: cx.focus_handle(),
                return_focus: None,
                draft_project: None,
                empty_help: false,
            },
            session_icon_picker: None,
            workspace_ui,
            workspace_ui_writer,
            beta,
            crash_report_location,
            reported_locale: None,
            terminal_snapshot_directory,
            performance,
            settings_document,
            original_workspace_ui_migration_pending,
            project_persistence_key,
            feed,
            #[cfg(feature = "parity-probe")]
            parity: Default::default(),
            startup_metadata_applied: false,
            resize_drag: None,
            resize_handles: right_dock::ResizeHandleState::default(),
            left_dock_transition: None,
            right_dock_transition: None,
            dock_transition_generation: 0,
            surfaces: SurfaceStore::new(ShellHost::clock(cx)),
            directories: directory_map::DirectoryUiState::default(),
            right_panel_hovered_index: None,
            right_panel_hover_pill_index: None,
            pointer_position: Point::default(),
            tooltip: ui_core::TooltipTracker::default(),
            tooltip_anchor: gpui::Bounds::default(),
            palette_preview_generation: 0,
            sidebar_preview_generation: 0,
            sidebar_hovered_session: None,
            sidebar_preview_target: None,
            sidebar_preview_visible: None,
            sidebar_preview_last_exchange: RefCell::new(None),
            sidebar_preview_anchor: SessionPreviewAnchor::Row { top: 12.0 },
            sidebar_preview_selected_session: None,
            sidebar_preview_turn_generation: 0,
            tab_context_menu: None,
            sidebar_project_menu: None,
            session_menu: None,
            session_header_bounds: Default::default(),
            archive_list: None,
            archive_popover_anchor_y: Pixels::ZERO,
            archive_popover_active_index: 0,
            archive_popover_pressed: None,
            archive_popover_press_transition: None,
            archive_popover_press_generation: 0,
            archive_popover_scroll: gpui::UniformListScrollHandle::new(),
            palette_results_scroll: ScrollHandle::new(),
            palette_reveal_active: Cell::new(false),
            composer_popover_scroll: gpui::UniformListScrollHandle::new(),
            composer_session_matcher: RefCell::default(),
            composer_popover_reveal_active: Cell::new(false),
            archive_observation: HashMap::new(),
            session_tab_check: Default::default(),
            collapsed_projects: HashSet::new(),
            unfolded_session_lists: HashSet::new(),
            collapsed_session_groups: HashSet::new(),
            collapsed_delegations: HashSet::new(),
            relation_refs_requested: RefCell::default(),
            sidebar_relation_hovered_session: None,
            sidebar_customize: None,
            project_switcher_anchor: Point::default(),
            project_switcher_open: false,
            project_switcher_active_index: 0,
            overview_project_switcher_open: false,
            overview_project_switcher_active_index: 0,
            overview_project_switcher_query: String::new(),
            workspace_folder_prompt_open: false,
            header_focus: Default::default(),
            observed_search_focus: None,
            search_focus_subscriptions: Vec::new(),
            document_selection: Default::default(),
            startup_workspace_resolved: false,
            reopening_workspace: false,
            empty_pane_drafts: HashMap::new(),
            pane_drop_preview: None,
            project_open_pending: None,
            project_open_error: None,
            workspace_leader_deadline: None,
            focus: cx.focus_handle(),
            _subscriptions: vec![
                model_change_subscription,
                sessions_subscription,
                workspace_subscription,
                documents_subscription,
                settings_subscription,
                agents_subscription,
                focus_recovery_subscription,
                appearance_subscription,
                bounds_subscription,
                edge_preferences_subscription,
                cx.observe_global::<conversation::CapturePrivacy>(|shell, cx| {
                    shell.sync_capture_privacy(cx)
                }),
                activation_subscription,
                merge_template_focus_subscription,
            ],
            metrics,
            performance_script_started: false,
            performance_activity: None,
        }
    }

    pub(super) fn start_performance_script_if_requested(&mut self, cx: &mut Context<Self>) {
        if self.performance_script_started || self.window_id != "primary" {
            return;
        }
        let Some(perf) = self.performance.clone() else {
            return;
        };
        let Some(report_path) = perf.setting("CHRO_PERF_REPORT").map(PathBuf::from) else {
            return;
        };
        self.performance_script_started = true;
        if matches!(
            perf.setting("CHRO_PERF_SCENARIO").as_deref(),
            Some("idle" | "running-session" | "interaction" | "transcript-scroll")
        ) {
            self.start_idle_performance_script(perf.clone(), report_path, cx);
            return;
        }
        if perf.setting("CHRO_PERF_SCENARIO").as_deref() == Some("resize-docks") {
            self.start_resize_performance_script(perf.clone(), report_path, cx);
            return;
        }
        if perf.setting("CHRO_PERF_SCENARIO").as_deref() == Some("text-selection") {
            self.start_text_selection_script(perf.clone(), report_path, cx);
            return;
        }
        if perf.setting("CHRO_PERF_SCENARIO").as_deref() == Some("tab-switch") {
            self.start_tab_switch_performance_script(perf.clone(), report_path, cx);
            return;
        }
        if perf.setting("CHRO_PERF_SCENARIO").as_deref() == Some("sidebar") {
            self.start_sidebar_performance_script(perf.clone(), report_path, cx);
            return;
        }
        if perf.setting("CHRO_PERF_SCENARIO").as_deref() == Some("edge") {
            self.start_edge_performance_script(perf.clone(), report_path, cx);
            return;
        }
        if perf.setting("CHRO_PERF_SCENARIO").as_deref() == Some("startup-workspace") {
            self.start_workspace_startup_performance_script(perf.clone(), report_path, cx);
            return;
        }
        let frames = perf
            .setting("CHRO_PERF_SCRIPT_FRAMES")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(240)
            .clamp(1, 5_000);
        let idle_ms = perf
            .setting("CHRO_PERF_IDLE_MS")
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(1_000)
            .min(60_000);
        let exit_after_report = perf.flag("CHRO_PERF_EXIT_AFTER_REPORT");
        let original_left_dock_collapsed = self.workspace.chrome.left_dock.collapsed;
        let original_release_notes_open = self.release_notes_open;
        let window_handle = self.window_handle;
        cx.spawn(async move |shell, cx| {
            for frame in 0..frames {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let (rendered_tx, rendered_rx) = futures::channel::oneshot::channel();
                let updated = window_handle.update(cx, |_view, window, app| {
                    let updated = shell
                        .update(app, |shell, cx| {
                            shell.metrics.begin_input("perf-script");
                            shell.workspace.chrome.left_dock.collapsed =
                                !shell.workspace.chrome.left_dock.collapsed;
                            // Exercise a real, long, scrollable product surface
                            // as well as the chrome. The bundled release history
                            // is deterministic and contains no synthetic data.
                            let phase = frame % 120;
                            shell.release_notes_open = (30..90).contains(&phase);
                            shell.right_panel_focused_index = frame % 3;
                            cx.notify();
                        })
                        .is_ok();
                    window.on_next_frame(move |_window, _app| {
                        let _ = rendered_tx.send(());
                    });
                    // `notify` invalidates the entity, while `refresh` asks the
                    // platform window for an actual frame. This explicit
                    // refresh edge provides deterministic redraws and is
                    // required here because macOS may otherwise coalesce all
                    // redraws for a newly-created, background performance
                    // window behind the onboarding overlay.
                    window.refresh();
                    updated
                });
                if !matches!(updated, Ok(true)) {
                    return;
                }
                let frame_timeout = cx.background_executor().timer(Duration::from_millis(100));
                let _ =
                    futures::future::select(Box::pin(rendered_rx), Box::pin(frame_timeout)).await;
            }
            let (settled_tx, settled_rx) = futures::channel::oneshot::channel();
            let _ = window_handle.update(cx, |_view, window, app| {
                let _ = shell.update(app, |shell, cx| {
                    shell.workspace.chrome.left_dock.collapsed = original_left_dock_collapsed;
                    shell.release_notes_open = original_release_notes_open;
                    shell.metrics.begin_input("perf-script-settle");
                    cx.notify();
                });
                window.on_next_frame(move |_window, _app| {
                    let _ = settled_tx.send(());
                });
                window.refresh();
            });
            let settle_timeout = cx.background_executor().timer(Duration::from_millis(100));
            let _ = futures::future::select(Box::pin(settled_rx), Box::pin(settle_timeout)).await;
            if let Some(marker) = perf.setting("CHRO_PERF_IDLE_MARKER").map(PathBuf::from) {
                if let Err(error) = perf.write(&marker, "idle\n") {
                    tracing::error!(
                        target: "chro_perf",
                        path = %marker.display(),
                        %error,
                        "performance idle marker failed"
                    );
                }
            }
            cx.background_executor()
                .timer(Duration::from_millis(idle_ms))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                let report = shell.privacy_safe_diagnostic_export(cx);
                match perf.write(&report_path, &report) {
                    Ok(()) => tracing::info!(
                        target: "chro_perf",
                        path = %report_path.display(),
                        frames,
                        idle_ms,
                        "performance report written"
                    ),
                    Err(error) => tracing::error!(
                        target: "chro_perf",
                        path = %report_path.display(),
                        %error,
                        "performance report failed"
                    ),
                }
                if exit_after_report {
                    cx.quit();
                }
            });
        })
        .detach();
    }

    /// Follows the backend's phase: the window's drivers run while it is
    /// ready, and the feed reports the phase.
    fn apply_backend_status(&mut self, state: BackendState) {
        let ready = state == BackendState::Ready;
        self.api.publish_backend(state);
        if ready && self.backend_drivers.is_none() {
            self.backend_drivers = Some(crate::services::backend_drivers::follow(
                self.host.clone(),
                self.api.clone(),
            ));
        } else if !ready {
            if let Some(drivers) = self.backend_drivers.take() {
                drivers.abort();
            }
        }
    }

    /// The wall-clock time now, from the host clock.
    pub(crate) fn utc_now(&self) -> chrono::DateTime<chrono::Utc> {
        crate::shell::host::utc_now(&*self.clock)
    }

    /// The local wall-clock time now, from the host clock.
    pub(crate) fn local_now(&self) -> chrono::DateTime<chrono::Local> {
        crate::shell::host::local_now(&*self.clock)
    }

    /// The platform the host runs on.
    pub(crate) fn platform(&self) -> ui_core::host::Platform {
        self.clock.environment().platform
    }

    /// Opens `path`, a folder on the host, in `application` through the
    /// host; a failure reaches `failed` with its description.
    pub(crate) fn open_in_application(
        &self,
        path: String,
        application: crate::open_in::OpenInAppId,
        failed: impl FnOnce(&mut Self, String, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let opened = self
            .host
            .open_external(ui_core::host::ExternalTarget::Workspace {
                server_path: path,
                application: application.storage_value().into(),
            });
        cx.spawn(async move |shell, cx| {
            if let Err(error) = opened.await {
                let _ = shell.update(cx, |shell, cx| failed(shell, error.to_string(), cx));
            }
        })
        .detach();
    }

    /// Opens the file at `path` on the host with its default application.
    pub(crate) fn open_with_default_application(
        &self,
        path: String,
        failed: impl FnOnce(&mut Self, String, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.open_external_file(
            ui_core::host::ExternalTarget::File {
                server_path: path,
                application: None,
            },
            failed,
            cx,
        );
    }

    fn open_external_file(
        &self,
        target: ui_core::host::ExternalTarget,
        failed: impl FnOnce(&mut Self, String, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let opened = self.host.open_external(target);
        cx.spawn(async move |shell, cx| {
            if let Err(error) = opened.await {
                let _ = shell.update(cx, |shell, cx| failed(shell, error.to_string(), cx));
            }
        })
        .detach();
    }

    /// Whether the backend is ready to serve requests and resources.
    pub(crate) fn backend_ready(&self) -> bool {
        self.backend_ready
    }

    /// The backend over this window's host transport, while the backend is
    /// ready.
    pub(crate) fn backend(&self) -> Option<crate::services::backend::Backend> {
        self.backend_ready()
            .then(|| crate::services::backend::Backend::new(self.host.clone()))
    }

    /// Runs a host lifecycle action after the current update, reporting a
    /// refusal in the log; results that matter arrive as host events.
    pub(crate) fn lifecycle(&self, action: ui_core::host::Lifecycle, cx: &mut Context<Self>) {
        let request = self.host.lifecycle(action.clone());
        cx.spawn(async move |_, _| {
            if let Err(error) = request.await {
                tracing::warn!(%error, ?action, "host lifecycle action failed");
            }
        })
        .detach();
    }

    /// One event from this window's host.
    pub(crate) fn on_host_event(
        &mut self,
        event: ui_core::host::HostEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use ui_core::host::HostEvent;
        match event {
            HostEvent::Route(route) => self.open_route(&route, window, cx),
            HostEvent::CloseRequested => self.prepare_window_close(window, cx),
            HostEvent::EnvironmentChanged(environment) => {
                crate::motion::sync_with_system(cx);
                let _ = environment;
                cx.notify();
            }
            HostEvent::AccessibilityAction(request) => {
                if let Some(action) = self.accessibility.action(&request) {
                    self.perform_accessibility_action(action, window, cx);
                }
            }
            HostEvent::BackendStatus { phase, message } => {
                let state = BackendState::from_status(&phase, message);
                let ready = state == BackendState::Ready;
                self.apply_backend_status(state);
                // The resident backend's status decides what ⌘Q does.
                if ready {
                    self.refresh_resident_backend(cx);
                }
            }
            HostEvent::NativeResult { operation, json } => {
                self.apply_native_result(&operation, json, cx)
            }
        }
    }

    /// Opens what a host route names: a session or a view.
    pub fn open_route(&mut self, route: &str, window: &mut Window, cx: &mut Context<Self>) {
        crate::activation::window(window);
        if !self.show_route(route, cx) {
            tracing::warn!(route, "host route not opened");
        }
    }

    /// Shows what `route` names without bringing the window forward: a
    /// session (with its reveal) or a view; `/`, the home, every window
    /// already shows. `false` when nothing opened: the route is unknown, or
    /// names a session this window has not loaded.
    pub(crate) fn show_route(&mut self, route: &str, cx: &mut Context<Self>) -> bool {
        if route == "/" {
            return true;
        }
        match ShellRoute::parse(route) {
            Some(ShellRoute::Session(target)) => self.show_session_target(target, cx),
            Some(ShellRoute::View(view)) => self.edge_main_view(&view, cx),
            None => false,
        }
    }

    fn apply_native_result(
        &mut self,
        operation: &str,
        json: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        match operation {
            crate::updater::UPDATE_STATUS => match serde_json::from_value(json) {
                Ok(event) => self.apply_updater_event(event, cx),
                Err(error) => tracing::error!(%error, "malformed update status"),
            },
            crate::cli_registration::CLI_STATUS => match serde_json::from_value(json) {
                Ok(result) => self.apply_cli_status(result, cx),
                Err(error) => tracing::error!(%error, "malformed CLI status"),
            },
            crate::agent_status::SKILL_REPORT => match serde_json::from_value(json) {
                Ok(result) => self.apply_skill_report(result, cx),
                Err(error) => tracing::error!(%error, "malformed skill report"),
            },
            other => tracing::warn!(operation = other, "unknown native result"),
        }
    }

    pub(super) fn activate_window(&self, cx: &mut Context<Self>) {
        let window_handle = self.window_handle;
        cx.defer(move |cx| {
            crate::activation::app(cx);
            let _ = window_handle.update(cx, |_view, window, _cx| {
                crate::activation::window(window);
            });
        });
    }

    pub(super) fn open_external_url(&mut self, url: &str, cx: &mut Context<Self>) {
        if let Err(error) = crate::external_navigation::open(cx, url) {
            self.show_toast(error, true, cx);
        }
    }

    pub(super) fn refresh_tray(&self, cx: &App) {
        let _profile = crate::metrics::idle::detail("housekeeping.tray");
        let count = self
            .sessions
            .read(cx)
            .backend_tasks()
            .iter()
            .filter(|task| self.session_activity(task, cx).is_busy())
            .count()
            .min(u32::MAX as usize) as u32;
        if let Err(error) = self.host.window_status(ui_core::host::WindowStatus {
            task_count: count,
            attention: self.attention,
        }) {
            tracing::warn!(%error, "window status not published");
        }
    }

    pub(super) fn apply_deep_links(&mut self, cx: &mut Context<Self>) {
        let urls = crate::deep_link::drain_urls();
        if !urls.is_empty() {
            self.activate_window(cx);
        }
        let received_at = ShellHost::now(cx);
        for raw in urls {
            match crate::deep_link::parse(&raw) {
                Ok(target) => {
                    if let DeepLinkTarget::Run(run_id) = target {
                        self.api.request_run_lookup(run_id);
                    }
                    self.pending_deep_links.push_back(PendingDeepLink {
                        target,
                        received_at,
                        command: None,
                    });
                }
                Err(error) => self.show_toast(error.to_string(), true, cx),
            }
        }

        let mut unresolved = VecDeque::new();
        while let Some(pending) = self.pending_deep_links.pop_front() {
            if self.open_deep_link(pending.target, cx) {
                if let Some((ticket, panel)) = pending.command {
                    self.finish_open_command(ticket, panel, cx);
                }
                continue;
            }
            if ShellHost::now(cx).saturating_duration_since(pending.received_at)
                >= DEEP_LINK_RESOLUTION_TIMEOUT
            {
                let message = format!("Could not find {}", pending.target.description());
                match pending.command {
                    Some((ticket, _)) => self.settle_view_command(
                        ticket,
                        Err(crate::services::CommandError::NotFound(message)),
                        cx,
                    ),
                    None => self.show_toast(message, true, cx),
                }
            } else {
                unresolved.push_back(pending);
            }
        }
        self.pending_deep_links = unresolved;
    }

    pub(super) fn start_update_check(&mut self, user_initiated: bool, cx: &mut Context<Self>) {
        if !self.updater.begin_check(user_initiated) {
            if user_initiated && matches!(self.updater.view, crate::updater::UpdateView::Disabled) {
                self.show_toast(
                    self.ui_label(
                        "Automatic updates are unavailable in this build.",
                        "このバージョンでは自動更新を利用できません。",
                    )
                    .into(),
                    true,
                    cx,
                );
            }
            return;
        }
        self.update_action(ui_core::host::Lifecycle::CheckUpdate, cx);
        cx.notify();
    }

    pub(super) fn start_update_download(&mut self, cx: &mut Context<Self>) {
        if self.updater.begin_download().is_none() {
            return;
        }
        self.update_action(ui_core::host::Lifecycle::DownloadUpdate, cx);
        cx.notify();
    }

    pub(super) fn start_update_install(&mut self, cx: &mut Context<Self>) {
        if self.updater.begin_install().is_none() {
            return;
        }
        self.update_action(ui_core::host::Lifecycle::InstallUpdate, cx);
        cx.notify();
    }

    /// Starts an update action; a host refusal reads as that step failing.
    fn update_action(&self, action: ui_core::host::Lifecycle, cx: &mut Context<Self>) {
        use crate::updater::UpdaterEvent;
        use ui_core::host::Lifecycle;
        let request = self.host.lifecycle(action.clone());
        cx.spawn(async move |shell, cx| {
            if let Err(error) = request.await {
                let message = error.to_string();
                let event = match action {
                    Lifecycle::CheckUpdate => UpdaterEvent::Checked {
                        result: Err(message),
                    },
                    Lifecycle::DownloadUpdate => UpdaterEvent::Downloaded(Err(message)),
                    _ => {
                        let version = shell
                            .read_with(cx, |shell, _| match &shell.updater.view {
                                crate::updater::UpdateView::Installing { version } => {
                                    version.clone()
                                }
                                _ => String::new(),
                            })
                            .unwrap_or_default();
                        UpdaterEvent::InstallFailed { version, message }
                    }
                };
                let _ = shell.update(cx, |shell, cx| shell.apply_updater_event(event, cx));
            }
        })
        .detach();
    }

    pub(super) fn apply_updater_event(
        &mut self,
        event: crate::updater::UpdaterEvent,
        cx: &mut Context<Self>,
    ) {
        use crate::updater::UpdaterEvent;
        let event = match event {
            UpdaterEvent::Checked { result } => UpdaterEvent::Checked {
                result: result.map_err(|error| {
                    tracing::warn!(%error, "update check failed");
                    self.text(T::UpdateFailedMessage).to_string()
                }),
            },
            UpdaterEvent::Downloaded(result) => UpdaterEvent::Downloaded(result.map_err(|error| {
                tracing::warn!(%error, "update download failed");
                self.text(T::UpdateFailedMessage).to_string()
            })),
            UpdaterEvent::InstallFailed { version, message } => {
                tracing::warn!(%message, "update installation failed");
                UpdaterEvent::InstallFailed {
                    version,
                    message: self.text(T::UpdateFailedMessage).to_string(),
                }
            }
            unchanged @ (UpdaterEvent::Withdrawn | UpdaterEvent::DownloadProgress { .. }) => {
                unchanged
            }
        };
        self.updater.apply(event);
        cx.notify();
    }

    pub(super) fn open_deep_link(
        &mut self,
        target: DeepLinkTarget,
        cx: &mut Context<Self>,
    ) -> bool {
        match target {
            DeepLinkTarget::Home => {
                self.show_project_overview(cx);
                self.session_ui.active_task = None;
                self.persist_workspace_ui();
                cx.notify();
                true
            }
            DeepLinkTarget::Project(project_id) => {
                let exists = self
                    .sessions
                    .read(cx)
                    .backend_projects()
                    .iter()
                    .any(|project| project.id == project_id && !project.git_repo_path.is_empty());
                if exists {
                    self.open_project(project_id, cx);
                }
                exists
            }
            DeepLinkTarget::Task(task_id) => {
                let Some(task) = self.sessions.read(cx).display_task(task_id) else {
                    return false;
                };
                self.open_session(task.id, task.title, cx);
                true
            }
            DeepLinkTarget::Settings(section) => {
                self.open_settings(cx);
                if let Some(section) = section {
                    self.set_settings_section(section, cx);
                }
                true
            }
            DeepLinkTarget::Run(run_id) => {
                let Some((task_id, title)) =
                    self.sessions
                        .read(cx)
                        .task_runs()
                        .iter()
                        .find_map(|(task_id, state)| {
                            state
                                .runs()
                                .iter()
                                .any(|run| run.id == run_id)
                                .then(|| {
                                    self.sessions
                                        .read(cx)
                                        .display_task(*task_id)
                                        .map(|task| (*task_id, task.title))
                                })
                                .flatten()
                        })
                else {
                    return false;
                };
                self.open_session(task_id, title, cx);
                if let Some(tab_id) = self.active_surface_tab().and_then(|tab| {
                    matches!(
                        tab.kind,
                        TabKind::Session {
                            task_id: Some(candidate),
                            ..
                        } if candidate == task_id
                    )
                    .then_some(tab.id)
                }) {
                    self.set_tab_run_id(tab_id, task_id, Some(run_id), cx);
                    self.persist_workspace_ui();
                    cx.notify();
                }
                true
            }
        }
    }

    pub(super) fn apply_initial_route(&mut self, cx: &mut Context<Self>) {
        let Some(route) = self.initial_route_path.clone() else {
            return;
        };
        let path = route
            .split(['?', '#'])
            .next()
            .unwrap_or("/")
            .trim_matches('/');
        if path.is_empty() {
            self.initial_route_path = None;
            return;
        }
        let segments = path.split('/').collect::<Vec<_>>();
        let ["projects", project_key, remaining @ ..] = segments.as_slice() else {
            self.initial_route_path = None;
            return;
        };
        let Some(project) = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .find(|project| {
                project.id.to_string() == *project_key
                    || project.slug.as_deref() == Some(*project_key)
            })
            .cloned()
        else {
            return;
        };
        if !self.initial_route_project_applied
            && self
                .workspace
                .active_project()
                .and_then(|project| project.server_project_id)
                != Some(project.id)
        {
            self.switch_to_project(project.id, project.git_repo_path.clone(), cx);
        }
        self.initial_route_project_applied = true;

        let applied = match remaining {
            [] => {
                self.show_project_overview(cx);
                true
            }
            ["files"] => {
                self.capture_panel_open = false;
                self.pane_maximized = false;
                self.workspace
                    .chrome
                    .right_dock
                    .set_active_panel(Some(RightDockPanel::FileTree));
                self.ensure_active_workspace_tree(false, cx);
                true
            }
            ["gallery"] => {
                self.open_gallery(cx);
                true
            }
            ["settings"] => {
                self.open_settings(cx);
                true
            }
            ["skills"] => {
                self.open_skills(cx);
                true
            }
            ["session"] => {
                self.open_new_session_tab(cx);
                true
            }
            ["session", task_key] | ["session", task_key, _] => {
                let Some(task) = self
                    .sessions
                    .read(cx)
                    .backend_tasks()
                    .iter()
                    .find(|task| {
                        task.project_id == project.id
                            && (task.id.to_string() == *task_key
                                || task.slug.as_deref() == Some(*task_key))
                    })
                    .cloned()
                else {
                    return;
                };
                let active_is_task = self.active_surface_tab().is_some_and(|tab| {
                    matches!(
                        tab.kind,
                        TabKind::Session {
                            task_id: Some(active),
                            ..
                        } if active == task.id
                    )
                });
                if !active_is_task {
                    self.open_session(task.id, task.title, cx);
                }
                if let ["session", _, run_key] = remaining {
                    let Some(run_id) = crate::session_run_state::route_run_id(
                        self.sessions
                            .read(cx)
                            .task_runs()
                            .get(&task.id)
                            .map(|state| state.runs())
                            .unwrap_or(&[]),
                        run_key,
                    ) else {
                        return;
                    };
                    if let Some(tab_id) = self.active_surface_tab().map(|tab| tab.id) {
                        self.set_tab_run_id(tab_id, task.id, Some(run_id), cx);
                    }
                }
                true
            }
            _ => true,
        };
        if applied {
            self.land_at_route();
            self.initial_route_path = None;
            self.initial_route_project_applied = false;
            self.persist_workspace_ui();
            cx.notify();
        }
    }

    /// Opens the session `target` names, with its reveal; `false` when this
    /// window has not loaded that session (yet).
    pub(crate) fn show_session_target(
        &mut self,
        target: SessionNotificationTarget,
        cx: &mut Context<Self>,
    ) -> bool {
        let task = self.sessions.read(cx).backend_tasks().iter().find(|task| {
            let task_matches = task.id.to_string() == target.task_id
                || task.slug.as_deref() == Some(target.task_id.as_str());
            if !task_matches {
                return false;
            }
            self.sessions
                .read(cx)
                .backend_projects()
                .iter()
                .find(|project| project.id == task.project_id)
                .is_none_or(|project| {
                    project.id.to_string() == target.project_id
                        || project.slug.as_deref() == Some(target.project_id.as_str())
                })
        });
        let Some(task) = task else {
            return false;
        };
        self.open_session(task.id, task.title.clone(), cx);
        match target.reveal {
            None => {}
            Some(crate::task_notifications::SessionReveal::Changes) => {
                self.capture_panel_open = false;
                self.workspace.chrome.right_dock.active_panel = Some(RightDockPanel::SourceControl);
                self.workspace.chrome.right_dock.collapsed = false;
                self.persist_workspace_ui();
                cx.notify();
            }
            Some(crate::task_notifications::SessionReveal::File {
                path,
                task_run_id,
                line,
            }) => self.open_conversation_file_path(
                crate::task_notifications::SessionReveal::file_reference(&path, line),
                task_run_id,
                cx,
            ),
        }
        true
    }

    /// Show a session notification on the edge toolbar or as a system
    /// notification, whichever the user's settings route it to.
    pub(super) fn deliver_task_notification(
        &mut self,
        notification: crate::task_notifications::TaskNotification,
        cx: &mut Context<Self>,
    ) {
        if self.is_edge() {
            if self.edge.can_show() {
                let kind = match notification.kind {
                    crate::task_notifications::TaskNotificationKind::Completed => {
                        crate::edge::model::AttentionKind::Complete
                    }
                    crate::task_notifications::TaskNotificationKind::Failed => {
                        crate::edge::model::AttentionKind::Failed
                    }
                    crate::task_notifications::TaskNotificationKind::InputNeeded => {
                        crate::edge::model::AttentionKind::Question
                    }
                };
                if crate::edge::decide_from_edge(&notification.target.task_id, kind, true) {
                    self.edge_attention(notification, kind, cx);
                }
            }
        } else if crate::edge::route(
            self.edge_platform
                .as_ref()
                .and_then(|platform| platform.window()),
            &notification,
            true,
            cx,
        ) {
            self.show_system_notification(notification, cx);
        }
    }

    /// Hands a session notification to the host; a click on it comes back
    /// as the session's route.
    pub(super) fn show_system_notification(
        &self,
        notification: crate::task_notifications::TaskNotification,
        cx: &mut Context<Self>,
    ) {
        let route = ShellRoute::Session(notification.target.clone()).to_route();
        let request = self.host.notify(ui_core::host::Notification {
            key: format!("{}:{:?}", notification.target.task_id, notification.kind),
            title: notification.title.to_owned(),
            body: notification.body,
            route,
            sound: true,
        });
        cx.spawn(async move |_, _| {
            if let Err(error) = request.await {
                tracing::warn!(%error, "notification not shown");
            }
        })
        .detach();
    }

    /// Fetch the shared settings again; the feed applies them as at startup.
    fn reload_settings(&self) {
        self.api.request_appearance_config();
        self.api.request_editor_config();
        self.api.request_preferences();
        self.api.request_notification_config();
        self.api.request_executor_profile();
    }

    pub(super) fn apply_ui_feed(&mut self, mut feed: UiFeedSnapshot, cx: &mut Context<Self>) {
        let session = self.sessions.update(cx, |sessions, cx| {
            sessions.apply_feed(std::mem::take(&mut feed.session), cx)
        });
        let workspace = self.workspace_store.update(cx, |workspace, cx| {
            workspace.apply_feed(std::mem::take(&mut feed.workspace), cx)
        });
        let settings = self.settings.update(cx, |settings, cx| {
            settings.apply_feed(std::mem::take(&mut feed.settings), cx)
        });
        let agents = self.agents.update(cx, |agents, cx| {
            agents.apply_feed(std::mem::take(&mut feed.agents), cx)
        });
        let invalidation = self.feed_region_invalidation(&feed);
        self.startup_metadata_applied |= feed.startup_metadata_received;
        for event in feed.ui_events {
            match event.kind {
                backend_protocol::UiEventKind::OpenSettings => self.open_settings(cx),
                backend_protocol::UiEventKind::AutomationsChanged => self.refresh_automations(cx),
                backend_protocol::UiEventKind::SettingsChanged => self.reload_settings(),
                // Applied by the services' project feed, never forwarded.
                backend_protocol::UiEventKind::ProjectsChanged => {}
            }
        }
        if let Some(phase) = &feed.backend_phase {
            self.backend_ready = *phase == BackendState::Ready;
        }
        self.sessions.read(cx).project_paths().prepare(
            self.sessions.read(cx).backend_projects(),
            self.workspace_ui
                .layouts
                .keys()
                .map(Path::new)
                .chain(
                    self.workspace
                        .projects
                        .iter()
                        .map(|project| project.root.as_path()),
                )
                .chain(std::iter::once(Path::new(&self.project_persistence_key))),
        );
        let open_project_tabs = crate::open_projects::refresh(
            &self.session_ui.open_project_tabs,
            self.sessions.read(cx).backend_projects(),
        );
        if open_project_tabs != self.session_ui.open_project_tabs {
            self.session_ui.open_project_tabs = open_project_tabs;
            self.store_open_projects();
        }
        if let Some(workspace_path) = self.initial_workspace_path.clone() {
            if let Some(project) = self
                .sessions
                .read(cx)
                .backend_projects()
                .iter()
                .find(|project| {
                    crate::workspace_shell::normalize_workspace_path_for_key(&project.git_repo_path)
                        == crate::workspace_shell::normalize_workspace_path_for_key(&workspace_path)
                })
                .cloned()
            {
                self.initial_workspace_path = None;
                self.switch_to_project(project.id, project.git_repo_path, cx);
            }
        }
        self.admit_session_projects(cx);
        self.apply_initial_route(cx);
        if settings.locale {
            self.locale = self.settings.read(cx).locale();
            self.refresh_localized_inputs(cx);
        }
        if settings.show_hidden_entries && self.settings.read(cx).preferences().current().is_some()
        {
            // The services keep showing the listed tree until the new one
            // with or without hidden entries arrives.
            if let Some(scope) = self.active_workspace_scope(cx) {
                self.api.request_workspace_tree(scope, None, true);
            }
        }
        crate::session_read_state::merge_shared(&mut self.draft_ui_state);
        let epoch_changed = self.task_notification_epoch != feed.task_stream_epoch;
        if epoch_changed {
            self.task_notification_epoch = feed.task_stream_epoch;
            self.task_notification_tracker.reset();
        }
        self.observe_automation_tasks(cx);
        self.ensure_open_session_timelines(cx);
        // Completions and questions are transitions of the session list; a
        // feed that leaves it as it was has none to tell.
        if session.task_list || epoch_changed || settings.notifications {
            self.observe_task_transitions(feed.task_stream_epoch, cx);
        }
        if session.task_list {
            let current_task_ids = self
                .sessions
                .read(cx)
                .backend_tasks()
                .iter()
                .map(|task| task.id)
                .collect::<HashSet<_>>();
            self.conversation_views
                .sidebar_session_focus_handles
                .borrow_mut()
                .retain(|task_id, _| current_task_ids.contains(task_id));
        }
        self.apply_deep_links(cx);
        let open_task_ids = self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .filter_map(|tab| match tab.kind {
                TabKind::Session {
                    task_id: Some(task_id),
                    ..
                } => Some(task_id),
                _ => None,
            })
            .collect::<HashSet<_>>();
        for task_id in open_task_ids {
            self.ensure_title_edit_input(task_id, cx);
        }
        let display_tasks = self.sessions.read(cx).display_tasks().tasks;
        let title_updates = self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .filter_map(|tab| {
                let TabKind::Session {
                    task_id: Some(task_id),
                    ..
                } = tab.kind
                else {
                    return None;
                };
                display_tasks
                    .iter()
                    .find(|task| task.id == task_id && task.title != tab.title)
                    .map(|task| (tab.id, task.title.clone()))
            })
            .collect::<Vec<_>>();
        let mut titles_changed = false;
        for (tab_id, title) in title_updates {
            titles_changed |= self.workspace.layout.set_tab_title(tab_id, title);
        }
        if titles_changed {
            self.persist_workspace_ui();
        }
        if agents.profile_update {
            let update = self.agents.read(cx).profile_update().clone();
            self.reconcile_onboarding_agent_save(&update, cx);
        }
        // A new run reports what the task actually ran with, which supersedes
        // whatever the composer was holding for the next turn.
        for task_id in &session.executor_profiles {
            for tab in self.workspace.layout.tabs() {
                if matches!(tab.kind, TabKind::Session { task_id: Some(id), .. } if id == *task_id)
                {
                    self.session_profile_overrides.remove(&tab.id);
                }
            }
        }
        for result in feed.launch_results {
            self.apply_launch_result(result, cx);
        }
        let cli_status = self.agents.read(cx).cli_status();
        if self.cli_status_menu_open && cli_status.status().is_none() && !cli_status.is_loading() {
            self.api.request_cli_status();
        }
        // A state can move (loading, saving) while the configuration it holds
        // stays; only a changed configuration is applied.
        let theme = settings
            .appearance
            .then(|| {
                self.settings
                    .read(cx)
                    .appearance()
                    .current()
                    .map(|appearance| appearance.theme)
            })
            .flatten();
        if let Some(theme) = theme {
            self.settings_state.app_settings.appearance.theme = match theme {
                backend_protocol::AppTheme::System => ui_core::ThemeMode::System,
                backend_protocol::AppTheme::Light => ui_core::ThemeMode::Light,
                backend_protocol::AppTheme::Dark => ui_core::ThemeMode::Dark,
            };
            let theme = self.settings_state.app_settings.appearance.theme;
            self.settings_document
                .update(|stored| stored.appearance.theme = theme);
        }
        if self.metrics.is_enabled()
            && self.active_workspace_scope(cx).is_some_and(|scope| {
                matches!(
                    self.workspace_store.read(cx).trees().get(&scope),
                    Some(WorkspaceTreeState::Ready(_))
                )
            })
        {
            self.metrics.mark("active_file_tree_ready_ms");
        }
        self.hydrate_expanded_file_tree_directories(cx);
        self.advance_pending_file_tree_reveal(cx);
        for outcome in feed.editor_link_search_results {
            self.apply_editor_link_search_result(outcome, cx);
        }
        let documents = self.documents.update(cx, |documents, cx| {
            documents.apply_feed(
                std::mem::take(&mut feed.file_documents),
                std::mem::take(&mut feed.image_metadata),
                cx,
            )
        });
        self.ensure_file_editor_sessions(cx);
        for outcome in feed.cbase_query_results {
            self.apply_cbase_query_result(outcome, cx);
        }
        for outcome in feed.cbase_persist_results {
            self.apply_cbase_persist_result(outcome, cx);
        }
        for outcome in feed.cbase_property_mutation_results {
            self.apply_cbase_property_mutation_result(outcome, cx);
        }
        for invalidation in feed.cbase_invalidations {
            self.apply_cbase_invalidation(invalidation, cx);
        }
        for invalidation in feed.open_document_invalidations {
            self.apply_open_document_invalidation(invalidation, cx);
        }
        if settings.editor {
            self.apply_editor_presentation_to_fallbacks(cx);
            for (resource, session) in &mut self.file_codemirror_sessions {
                if let Some(content) = self
                    .file_editor_sessions
                    .get(resource)
                    .map(|editor| editor.doc().buffer.content())
                {
                    session.initial_frontmatter_body =
                        editor_view::FrontmatterDocument::parse(&content)
                            .body
                            .to_string();
                    if let Some(changes) = &mut session.changes {
                        changes.initial_text.clone_from(&content);
                        changes.initial_original.clone_from(&changes.sent_original);
                    }
                    session.initial_content = content;
                }
            }
        }
        for outcome in feed.workspace_file_operation_results {
            self.apply_workspace_file_operation_result(outcome, cx);
        }
        for write in feed.document_write_results {
            self.apply_document_write_result(write, cx);
        }
        self.ensure_open_file_documents(cx);
        self.ensure_open_file_images(cx);
        if self.workspace.chrome.right_dock.active_panel == Some(RightDockPanel::FileTree)
            && !self.workspace.chrome.right_dock.collapsed
        {
            self.ensure_active_workspace_tree(false, cx);
        }
        self.close_newly_archived_session_tabs(cx);
        self.reconcile_session_tabs(feed.task_stream_epoch, feed.session_checks, cx);
        if self.sidebar_preview_visible.is_some_and(|task_id| {
            self.sessions
                .read(cx)
                .backend_task(task_id)
                .is_none_or(|task| matches!(task.status, TaskStatus::Cancelled))
        }) {
            self.dismiss_sidebar_preview();
        }
        if let Some(task_id) = self.sidebar_preview_visible {
            self.request_sidebar_preview(task_id, cx);
        }
        if let Some(changes) = feed.ui_state {
            for (key, value) in changes {
                match value {
                    Some(value) => self.draft_ui_state.insert(key, value),
                    None => self.draft_ui_state.remove(&key),
                };
            }
            if self.drafts_hydrated {
                self.reconcile_attached_workspace_roots(cx);
            }
            self.hydrate_composer_drafts(cx);
            self.sync_edge(cx);
        }
        self.resolve_startup_workspace(cx);
        if let Some(active_project) = self.workspace.active_project.and_then(|id| {
            self.workspace
                .projects
                .iter_mut()
                .find(|project| project.project_id == id)
        }) {
            if active_project.server_project_id.is_none() {
                active_project.server_project_id = self
                    .sessions
                    .read(cx)
                    .backend_project_at(&active_project.root)
                    .map(|project| project.id);
            }
        }
        let dirty = self.conversation_model.update(cx, |model, cx| {
            model.restore_guards(feed.conversation_entries.keys(), cx);
            let dirty = model.apply_feed(feed.conversation_entries, feed.conversation_streams);
            model.forget(&feed.forgotten_tasks);
            dirty
        });
        for task in dirty {
            self.publish_capture_privacy(task, cx);
        }
        self.sync_directory_ui(cx);
        self.sync_conversation_list_states(cx);
        if settings.locale {
            self.conversation_views.invalidate_row_projections();
        } else if !documents.images.is_empty() {
            // Rows show an image as the backend described it: only the
            // conversations that show an image it answered for project again.
            let model = self.conversation_model.read(cx);
            let showing = self
                .surface_tabs()
                .into_iter()
                .filter(|tab| {
                    self.task_id_for_tab(tab.id)
                        .is_some_and(|task| model.shows_any_image(task, &documents.images))
                })
                .map(|tab| tab.id)
                .collect::<Vec<_>>();
            for tab in showing {
                self.conversation_views.invalidate_row_projection(tab);
            }
        }
        if !workspace.reviews.is_empty() {
            self.sync_diff_list_states(&workspace.reviews, cx);
            self.changed_file_trees
                .sync(self.workspace_store.read(cx).reviews());
        }
        self.sync_changed_file_trees(cx);
        if let Some(scope) = self.active_review_scope(cx) {
            if self
                .workspace_store
                .read(cx)
                .reviews()
                .state(scope)
                .is_none()
            {
                self.api
                    .request_review_refresh(scope, crate::review_state::RefreshTrigger::Background);
            }
        }
        self.sync_workspace_git_runtime(cx);
        self.resolve_pending_diff_reveal(cx);
        for result in feed.review_action_results {
            self.apply_review_action_result(result, cx);
        }
        if let Some(scope) = self.visible_review_scope(cx) {
            if self.workspace.chrome.right_dock.active_panel == Some(RightDockPanel::SourceControl)
            {
                self.ensure_review_commit_input(scope, cx);
            }
            if self
                .workspace_store
                .read(cx)
                .reviews()
                .state(scope)
                .is_none()
            {
                self.api
                    .request_review_refresh(scope, crate::review_state::RefreshTrigger::Background);
            }
        }
        let local_image_paths = conversation::local_image_paths(self.conversation_model.read(cx));
        for path in local_image_paths {
            if !self.documents.read(cx).images().contains_key(path) {
                self.api.request_image_metadata(path.clone());
            }
        }
        self.recompute_open_conversation_finds(cx);
        self.scroll_following_conversations_to_bottom();
        self.apply_latest_prompt_landings(cx);
        let mut promoted = false;
        for promotion in feed.task_promotions {
            let tab_id = TabId(promotion.origin_tab);
            let task_id = promotion.task.id;
            let had_pending_overlay = self
                .sessions
                .read(cx)
                .local()
                .pending_task_rows
                .contains_key(&tab_id);
            let already_listed = self.sessions.read(cx).backend_task(task_id).is_some();
            let owns_tab = self.surface_tab(tab_id).is_some_and(|tab| {
                matches!(
                    tab.kind,
                    TabKind::Overview | TabKind::Session { task_id: None, .. }
                ) || matches!(
                    tab.kind,
                    TabKind::Session {
                        task_id: Some(existing),
                        ..
                    } if existing == task_id
                )
            });
            if !owns_tab {
                if had_pending_overlay {
                    self.write_local(cx, |local| {
                        local.pending_task_rows.remove(&tab_id);
                        if !already_listed {
                            local.promoted_tasks.insert(task_id, promotion.task);
                        }
                    });
                }
                continue;
            }
            let task_title = promotion.task.title.clone();
            self.write_local(cx, |local| {
                local.pending_task_rows.remove(&tab_id);
                if !already_listed {
                    local.promoted_tasks.insert(task_id, promotion.task.clone());
                }
            });
            if let Some(surface) = self
                .session_cards
                .surfaces
                .values_mut()
                .find(|s| s.tab.id == tab_id)
            {
                surface.tab.kind = TabKind::Session {
                    task_id: Some(task_id),
                    run_id: None,
                };
                surface.tab.title = task_title.clone();
            } else {
                promoted |= self.workspace.layout.set_tab_kind(
                    tab_id,
                    TabKind::Session {
                        task_id: Some(task_id),
                        run_id: None,
                    },
                );
            }
            promoted |= self.workspace.layout.set_tab_title(tab_id, task_title);
            let pending_key = PromptQueueKey::Pending(tab_id);
            let task_key = PromptQueueKey::Task(task_id);
            if let Some(mut pending_item) = self.session_ui.prompt_queues.remove(&pending_key) {
                pending_item.request.task_id = Some(task_id);
                pending_item.request.create_task_id = None;
                pending_item.request.project_id = None;
                pending_item.request.project_path = None;
                let keep_pending = self
                    .session_ui
                    .prompt_queues
                    .get(&task_key)
                    .is_none_or(|task_item| pending_item.created_at >= task_item.created_at);
                if keep_pending {
                    self.session_ui.prompt_queues.insert(task_key, pending_item);
                }
                if self.session_ui.blocked_prompt_queues.remove(&pending_key) {
                    self.session_ui.blocked_prompt_queues.insert(task_key);
                }
            }
            for send_now in self.session_ui.send_now_prompt_items.values_mut() {
                if send_now.queue_key == pending_key {
                    send_now.queue_key = task_key;
                    send_now.item.request.task_id = Some(task_id);
                    send_now.item.request.create_task_id = None;
                    send_now.item.request.project_id = None;
                    send_now.item.request.project_path = None;
                }
            }
            if self.active_surface_tab().map(|tab| tab.id) == Some(tab_id) {
                self.session_ui.active_task = Some(task_id);
            }
        }
        if promoted {
            self.sync_conversation_list_states(cx);
            self.persist_workspace_ui();
        }
        for result in feed.prompt_dispatch_results {
            self.apply_prompt_dispatch_result(result, cx);
        }
        for result in feed.session_queue_results {
            self.apply_session_queue_result(result, cx);
        }
        self.prune_session_queue_ui();
        for result in feed.approval_response_results {
            let approval_id = result.approval_id;
            self.session_ui.approval_submitting.remove(&approval_id);
            if let Some(flow) = self.session_ui.approval_flows.get_mut(&approval_id) {
                flow.submitting = false;
            }
            match result.result {
                Ok(_) => {
                    self.session_ui
                        .approval_completed
                        .insert(approval_id.clone());
                    self.session_ui.approval_errors.remove(&approval_id);
                }
                Err(error) => {
                    if let Some(input) = self
                        .session_ui
                        .approval_other_inputs
                        .get(&approval_id)
                        .cloned()
                    {
                        cx.defer(move |cx| {
                            input.update(cx, |input, cx| input.set_disabled(false, cx))
                        });
                    }
                    if let Some(flow) = self.session_ui.approval_flows.get_mut(&approval_id) {
                        flow.error = Some(error.clone());
                    }
                    self.session_ui.approval_errors.insert(approval_id, error);
                }
            }
        }
        for result in feed.task_title_results {
            if self.session_ui.title_saves.get(&result.task_id) != Some(&result.requested_title) {
                continue;
            }
            self.session_ui.title_saves.remove(&result.task_id);
            match result.result {
                Ok(task) => {
                    self.session_ui.title_editing = self
                        .session_ui
                        .title_editing
                        .filter(|editing| *editing != result.task_id);
                    self.session_ui.title_save_errors.remove(&result.task_id);
                    let title = task.title.clone();
                    let listed = self
                        .sessions
                        .read(cx)
                        .backend_tasks()
                        .iter()
                        .any(|raw| raw.id == result.task_id && raw.title == title);
                    self.write_local(cx, |local| {
                        if listed {
                            local.title_overrides.remove(&result.task_id);
                        } else {
                            local.title_overrides.insert(result.task_id, title.clone());
                        }
                    });
                    let updates = self
                        .workspace
                        .layout
                        .tabs()
                        .into_iter()
                        .filter_map(|tab| {
                            matches!(
                                tab.kind,
                                TabKind::Session {
                                    task_id: Some(task_id),
                                    ..
                                } if task_id == result.task_id
                            )
                            .then_some(tab.id)
                        })
                        .collect::<Vec<_>>();
                    let mut changed = false;
                    for tab_id in updates {
                        changed |= self.workspace.layout.set_tab_title(tab_id, title.clone());
                    }
                    if changed {
                        self.persist_workspace_ui();
                    }
                }
                Err(error) => {
                    self.session_ui
                        .title_save_errors
                        .insert(result.task_id, error);
                    self.session_ui.title_editing = Some(result.task_id);
                }
            }
        }
        self.sync_approval_state(cx);
        self.reconcile_task_run_state(cx);
        self.resume_image_uploads(cx);
        self.process_ready_prompt_queues(cx);
        for result in feed.project_open_results {
            self.apply_project_open_result(result, cx);
        }
        for result in feed.general_chat_results {
            self.apply_general_chat_result(result, cx);
        }
        for result in feed.task_fork_results {
            self.apply_task_fork_result(result, cx);
        }
        for result in feed.composer_suggestion_results {
            self.apply_composer_suggestion_result(result);
            if self.focus_bar.is_some() {
                cx.notify();
            }
        }
        for result in feed.skills_panel_results {
            self.apply_skills_panel_result(result);
        }
        for result in feed.gallery_results {
            self.apply_gallery_result(result);
        }
        for result in feed.gallery_video_thumbnail_results {
            self.apply_gallery_video_thumbnail_result(result);
        }
        for result in feed.mobile_results {
            self.apply_mobile_result(result, cx);
        }
        for result in feed.mcp_config_results {
            self.apply_mcp_config_result(result, cx);
        }
        for result in feed.mcp_save_results {
            self.apply_mcp_save_result(result, cx);
        }
        for result in feed.mcp_status_results {
            self.apply_mcp_status_result(result, cx);
        }
        for result in feed.pi_credentials_results {
            self.apply_pi_credentials_result(result, cx);
        }
        for result in feed.pi_credential_mutation_results {
            self.apply_pi_credential_mutation_result(result, cx);
        }
        for result in feed.merge_settings_results {
            self.apply_merge_settings_result(result, cx);
        }
        for result in feed.merge_settings_save_results {
            self.apply_merge_settings_save_result(result, cx);
        }
        for result in feed.worktree_diagnostics_results {
            self.apply_worktree_diagnostics_result(result, cx);
        }
        for result in feed.worktree_cleanup_results {
            self.apply_worktree_cleanup_result(result, cx);
        }
        for result in feed.feature_flags_results {
            self.apply_feature_flags_result(result, cx);
        }
        for result in feed.project_branches_results {
            self.apply_project_branches_result(result);
        }
        for result in feed.image_upload_results {
            self.apply_image_upload_result(result);
            if self.focus_bar.is_some() {
                cx.notify();
            }
        }
        self.sync_cloud(cx);
        self.sync_execution_options(cx);
        if self
            .workspace
            .layout
            .tabs()
            .iter()
            .any(|tab| matches!(tab.kind, TabKind::Skills))
        {
            self.ensure_skills_panel_loaded(false, cx);
        }
        if self.settings_state.settings_modal_open
            || self
                .workspace
                .layout
                .tabs()
                .iter()
                .any(|tab| matches!(tab.kind, TabKind::Settings))
        {
            self.ensure_active_settings_section_loaded(false, cx);
        }
        self.ensure_open_galleries();
        self.sync_followed_feeds();
        let palette_items = self.palette_items(cx).len();
        self.workspace.command_palette.clamp(palette_items);
        if session.lists() && self.workspace.command_palette.open {
            self.schedule_palette_preview(cx);
        }
        if let Some(phase) = feed.backend_phase {
            self.hydration = match phase {
                BackendState::Idle => {
                    self.attention = ui_core::host::AttentionStatus::Waiting;
                    HydrationState::ShellOnly
                }
                BackendState::Starting => {
                    self.attention = ui_core::host::AttentionStatus::Waiting;
                    HydrationState::LoadingMetadata
                }
                BackendState::Ready => {
                    self.attention = ui_core::host::AttentionStatus::Connected;
                    HydrationState::Ready
                }
                BackendState::Failed(error) => {
                    self.attention = ui_core::host::AttentionStatus::Error;
                    HydrationState::Degraded(error)
                }
            };
        }
        self.refresh_tray(cx);
        if self.hydration.is_ready() {
            self.metrics.mark("interactive_ready_ms");
            self.start_performance_script_if_requested(cx);
        }
        self.mark_active_terminal_viewed(cx);
        #[cfg(feature = "edge-parity")]
        if let Some(config) = self
            .is_edge()
            .then(|| self.edge_platform().parity_config())
            .flatten()
            .filter(|config| config.fixtures)
        {
            // Project the same synthetic inputs before a feed-triggered frame,
            // after ordinary backend reconciliation/notification observation.
            self.edge_apply_probe_config(&config, cx);
        }
        self.edge_apply_data(cx);
        self.apply_api_commands(feed.api_commands, cx);
        if invalidation.all || !invalidation.regions.is_empty() {
            self.root_work.changed();
            cx.emit(invalidation);
        }
    }

    /// Flashes completed sessions on the edge and notifies about finished
    /// sessions and questions, from how the session list moved.
    fn observe_task_transitions(&mut self, epoch: u64, cx: &mut Context<Self>) {
        if self.is_edge() {
            let completed = self
                .edge
                .observe_flashes(self.sessions.read(cx).backend_tasks(), epoch);
            for task in completed {
                self.tell_unless_quiet(task, automations::Tell::Flash, cx);
            }
        }
        let notifications = self.task_notification_tracker.observe(
            self.sessions.read(cx).backend_tasks(),
            self.sessions.read(cx).backend_projects(),
            self.settings.read(cx).notifications().current(),
            self.window_active,
        );
        for (id, kind) in self.task_notification_tracker.take_ended() {
            crate::edge::end_attention(&id, kind);
        }
        for notification in notifications {
            let notification = notification.with_locale(self.locale());
            let task = notification.target.task_id.parse::<TaskId>().ok();
            match (notification.kind, task) {
                // A question needs the user whatever the run comes to.
                (crate::task_notifications::TaskNotificationKind::InputNeeded, _) | (_, None) => {
                    self.deliver_task_notification(notification, cx)
                }
                (_, Some(task)) => {
                    self.tell_unless_quiet(task, automations::Tell::Notification(notification), cx)
                }
            }
        }
    }

    pub(super) fn api_snapshot(&self, cx: &App) -> ApiSnapshot {
        let panes = self
            .workspace
            .layout
            .leaves()
            .into_iter()
            .map(|leaf| crate::services::ApiSnapshotPane {
                id: leaf.id,
                active_tab_id: leaf.active_tab_id,
                tabs: leaf
                    .tabs
                    .iter()
                    .map(|tab| crate::services::ApiSnapshotTab {
                        id: tab.id,
                        title: tab.title.clone(),
                        kind: tab.kind.clone(),
                    })
                    .collect(),
            })
            .collect::<Vec<_>>();
        ApiSnapshot {
            focused_pane_id: Some(self.workspace.layout.focused_pane_id),
            panes,
            git: self.workspace.git.clone(),
            providers: self.agents.read(cx).cli_status().providers(),
        }
    }

    pub(super) fn privacy_safe_diagnostic_export(&self, cx: &App) -> String {
        let generated_at_ms = u64::try_from(ShellHost::unix_millis(cx)).unwrap_or_default();
        let (conversation_count, conversation_stream_count) =
            self.conversation_model.read(cx).counts();
        let report = serde_json::json!({
            "schema_version": 1,
            "generated_at_ms": generated_at_ms,
            "application": {
                "name": "Chro",
                "version": crate::product::version(),
                "platform": format!("{:?}", self.platform()),
                "contract_revision": server_contract::CONTRACT_REV,
                "contract_source_commit": server_contract::SOURCE_COMMIT,
                "contract_route_count": server_contract::catalog().routes.len(),
            },
            "launch": self.metrics.launch_snapshot(),
            "runtime": self.metrics.runtime_snapshot(),
            "runtime_timing_scope": {
                "frame": "full shell Render entry to view construction completion",
                "present": "shell Render entry to the next native frame callback",
                "cadence": "successive native callbacks for the same activity",
            },
            "backend": {
                "hydration": self.hydration.label(),
                "connected": self.backend_ready,
                "project_count": self.sessions.read(cx).backend_projects().len(),
                "task_count": self.sessions.read(cx).backend_tasks().len(),
                "conversation_count": conversation_count,
                "conversation_stream_count": conversation_stream_count,
            },
            "surfaces": {
                "pane_count": self.workspace.layout.leaves().len(),
                "tab_count": self.workspace.layout.tabs().len(),
                "file_editor_count": self.file_editor_sessions.len(),
                "cbase_count": self.knowledge_views.sessions.len(),
                "browser_count": self.browser_sessions.len(),
                "terminal_count": self.terminal_sessions.len(),
            },
            "pending": {
                "prompt_count": self.sessions.read(cx).local().pending_prompts.len(),
                "file_operation_count": self.pending_workspace_file_operations.len(),
                "deep_link_count": self.pending_deep_links.len(),
            },
            "recovery": {
                "render_failure_visible": self.render_failure.is_some(),
                "render_error_count": self.render_error_count,
                "previous_crash_available": self.crash_report_location.is_some(),
            },
            "privacy": {
                "contains_user_content": false,
                "contains_paths": false,
                "contains_urls": false,
                "contains_credentials": false,
            },
        });
        crate::diagnostic_text::redact_credentials(
            &serde_json::to_string_pretty(&report)
                .unwrap_or_else(|error| format!("diagnostic serialization failed: {error}")),
        )
    }

    fn apply_api_commands(&mut self, commands: Vec<ApiCommand>, cx: &mut Context<Self>) {
        let mut changed = false;
        for command in commands {
            match command {
                ApiCommand::SetTabTitle { tab, title } => {
                    changed |= self.workspace.layout.set_tab_title(TabId(tab), title);
                }
                ApiCommand::Open {
                    ticket,
                    target,
                    panel,
                } => {
                    // The same queue a clicked `chro://` link goes through, so
                    // a session the window has not loaded yet still opens.
                    self.activate_window(cx);
                    if let DeepLinkTarget::Run(run_id) = target {
                        self.api.request_run_lookup(run_id);
                    }
                    self.pending_deep_links.push_back(PendingDeepLink {
                        target,
                        received_at: ShellHost::now(cx),
                        command: Some((ticket, panel)),
                    });
                    self.apply_deep_links(cx);
                }
                ApiCommand::Action { ticket, action } => self.run_view_action(ticket, action, cx),
            }
        }
        if changed {
            self.persist_workspace_ui();
        }
    }

    /// Publish the window state and the command's outcome together.
    fn settle_view_command(&self, ticket: u64, outcome: crate::services::CommandOutcome, cx: &App) {
        self.api
            .settle_view_command(self.api_snapshot(cx), ticket, outcome);
    }

    /// An opened target is reported once its panel is showing too. Choosing
    /// a panel needs the window, which only a deferred update has.
    fn finish_open_command(
        &mut self,
        ticket: u64,
        panel: Option<::workspace::RightDockPanel>,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = panel else {
            self.settle_view_command(ticket, Ok(()), cx);
            return;
        };
        let shell = cx.weak_entity();
        let handle = self.window_handle;
        cx.defer(move |cx| {
            let shown = handle.update(cx, |_, window, cx| {
                let _ = shell.update(cx, |shell, cx| shell.select_right_panel(panel, window, cx));
            });
            let _ = shell.update(cx, |shell, cx| {
                let outcome = shown.map_err(|error| {
                    crate::services::CommandError::Failed(format!("the window is gone: {error}"))
                });
                shell.settle_view_command(ticket, outcome, cx);
            });
        });
    }

    /// Dispatch the action as its menu item would, then report it. GPUI runs
    /// dispatched actions in a deferred turn, so the report is deferred
    /// behind it and sees the state the action left.
    fn run_view_action(
        &mut self,
        ticket: u64,
        action: crate::workspace_actions::ViewAction,
        cx: &mut Context<Self>,
    ) {
        let built = match cx.build_action(action.gpui_name(), None) {
            Ok(built) => built,
            Err(error) => {
                self.settle_view_command(
                    ticket,
                    Err(crate::services::CommandError::Failed(format!(
                        "cannot run it here: {error}"
                    ))),
                    cx,
                );
                return;
            }
        };
        let shell = cx.entity().downgrade();
        let handle = self.window_handle;
        cx.defer(move |cx| {
            let dispatched = handle.update(cx, |_, window, cx| window.dispatch_action(built, cx));
            cx.defer(move |cx| {
                let _ = shell.update(cx, |shell, cx| {
                    let outcome = dispatched.map_err(|error| {
                        crate::services::CommandError::Failed(format!(
                            "the window is gone: {error}"
                        ))
                    });
                    shell.settle_view_command(ticket, outcome, cx);
                });
            });
        });
    }

    pub(super) fn task_id_for_tab(&self, tab_id: TabId) -> Option<TaskId> {
        self.surface_tab(tab_id).and_then(|tab| match tab.kind {
            TabKind::Session { task_id, .. } => task_id,
            _ => None,
        })
    }

    pub(super) fn prompt_queue_key_for_tab(&self, tab_id: TabId) -> PromptQueueKey {
        self.task_id_for_tab(tab_id)
            .map(PromptQueueKey::Task)
            .unwrap_or(PromptQueueKey::Pending(tab_id))
    }

    pub(super) fn prompt_queue_item_for_tab(&self, tab_id: TabId) -> Option<&PromptQueueItem> {
        self.session_ui
            .prompt_queues
            .get(&self.prompt_queue_key_for_tab(tab_id))
    }

    /// Edits the session writes in flight as one change.
    pub(super) fn write_local<R>(
        &self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut session::LocalWrites) -> R,
    ) -> R {
        self.sessions
            .update(cx, |sessions, cx| sessions.write_local(cx, edit))
    }

    /// The session a tab shows, with the tab's own send or stop in flight.
    pub(super) fn tab_session(&self, tab_id: TabId, cx: &App) -> SessionProjection {
        self.sessions
            .read(cx)
            .tab_projection(tab_id, self.task_id_for_tab(tab_id))
    }

    /// What the session listed as `task` is doing.
    pub(super) fn session_activity(
        &self,
        task: &backend_protocol::Task,
        cx: &App,
    ) -> SessionActivity {
        self.sessions.read(cx).activity(task)
    }

    pub(super) fn tab_is_sending(&self, tab_id: TabId, cx: &App) -> bool {
        self.tab_session(tab_id, cx).activity.is_busy()
    }

    /// A stop was asked for here, or the run records one, and its process
    /// has not exited yet.
    pub(super) fn tab_is_stopping(&self, tab_id: TabId, cx: &App) -> bool {
        self.tab_session(tab_id, cx).activity == SessionActivity::Stopping
    }

    pub(super) fn tab_worktree_cleaned_up(&self, tab_id: TabId, cx: &App) -> bool {
        let Some(task_id) = self.task_id_for_tab(tab_id) else {
            return false;
        };
        let task_deleted = self
            .sessions
            .read(cx)
            .backend_task(task_id)
            .is_some_and(|task| task.worktree_deleted);
        selected_worktree_cleaned(
            self.sessions
                .read(cx)
                .task_runs()
                .get(&task_id)
                .map(|state| state.runs())
                .unwrap_or(&[]),
            self.selected_run_id_for_tab(tab_id, cx),
            task_deleted,
        )
    }

    pub(super) fn selected_run_id_for_tab(
        &self,
        tab_id: TabId,
        cx: &App,
    ) -> Option<backend_protocol::RunId> {
        match self.surface_tab(tab_id).map(|tab| &tab.kind) {
            Some(TabKind::Session {
                task_id: Some(task_id),
                run_id,
            }) => self
                .sessions
                .read(cx)
                .task_runs()
                .get(task_id)
                .and_then(|state| select_target_run_id(state.runs(), *run_id)),
            _ => None,
        }
    }

    pub(super) fn set_tab_run_id(
        &mut self,
        tab_id: TabId,
        task_id: TaskId,
        run_id: Option<backend_protocol::RunId>,
        cx: &App,
    ) {
        let Some(kind) = self.surface_tab(tab_id).map(|tab| tab.kind.clone()) else {
            return;
        };
        if !matches!(kind, TabKind::Overview | TabKind::Session { .. }) {
            return;
        }
        let already_owned = matches!(
            kind,
            TabKind::Session {
                task_id: Some(owner),
                ..
            } if owner == task_id
        );
        let next = TabKind::Session {
            task_id: Some(task_id),
            run_id,
        };
        if !already_owned {
            // The tab still wears a launcher label from the home or new-chat
            // surface, so it takes the task's own title the moment the task
            // claims it. A task the backend has not described yet falls back
            // to the title the pending row derived from the prompt.
            let title = [
                self.sessions
                    .read(cx)
                    .display_task(task_id)
                    .map(|task| task.title),
                self.sessions
                    .read(cx)
                    .local()
                    .pending_task_rows
                    .get(&tab_id)
                    .map(|pending| pending.task.title.clone()),
            ]
            .into_iter()
            .flatten()
            .find(|title| !title.trim().is_empty())
            .unwrap_or_else(|| next.default_title());
            self.workspace.layout.set_tab_title(tab_id, title);
        }
        if let Some(surface) = self
            .session_cards
            .surfaces
            .values_mut()
            .find(|s| s.tab.id == tab_id)
        {
            surface.tab.kind = next;
            if let Some(task) = self
                .sessions
                .read(cx)
                .backend_tasks()
                .iter()
                .find(|t| t.id == task_id)
            {
                surface.tab.title = task.title.clone();
            }
        } else {
            self.workspace.layout.set_tab_kind(tab_id, next);
        }
    }

    pub(super) fn reconcile_task_run_state(&mut self, cx: &mut Context<Self>) {
        let tabs = self
            .surface_tabs()
            .into_iter()
            .filter_map(|tab| match tab.kind {
                TabKind::Session {
                    task_id: Some(task_id),
                    ..
                } => Some((tab.id, task_id)),
                _ => None,
            })
            .collect::<Vec<_>>();

        for (tab_id, task_id) in tabs {
            let Some(stream) = self.sessions.read(cx).task_runs().get(&task_id) else {
                continue;
            };
            let pending_run_id = self
                .sessions
                .read(cx)
                .local()
                .pending_prompts
                .get(&tab_id)
                .and_then(|pending| pending.phase.run_id());
            let pending_is_terminal = pending_run_id.is_some_and(|run_id| {
                stream.runs().iter().any(|run| {
                    run.id == run_id
                        && !matches!(
                            run.status,
                            backend_protocol::RunStatus::Pending
                                | backend_protocol::RunStatus::Running
                        )
                })
            });
            if pending_is_terminal {
                self.end_conversation_anchor(tab_id);
                self.write_local(cx, |local| local.end_send(tab_id));
            }
        }
    }

    pub(super) fn restore_failed_prompt(
        &mut self,
        tab_id: TabId,
        restoration: Option<PromptRestoration>,
        error: String,
        cx: &mut Context<Self>,
    ) {
        // A failed send only refills an empty composer: text typed since the
        // send, or a draft kept while the conflict tray sent its own prompt,
        // is newer than the failed prompt and stays.
        let composer_empty = self
            .composers
            .get(&tab_id)
            .is_none_or(|composer| composer.read(cx).content().trim().is_empty());
        if let Some(restoration) = restoration.filter(|_| composer_empty) {
            let text = restoration.draft.text_content();
            let atoms = Self::composer_inline_atoms(&restoration.draft);
            self.save_composer_draft(tab_id, restoration.draft);
            if let Some(composer) = self.composers.get(&tab_id).cloned() {
                cx.defer(move |cx| {
                    composer.update(cx, |input, cx| {
                        input.set_content(text, cx);
                        input.set_inline_atoms(atoms, cx);
                    });
                });
            }
        }
        self.session_ui.prompt_errors.insert(tab_id, error);
    }

    pub(super) fn apply_prompt_dispatch_result(
        &mut self,
        result: PromptDispatchResult,
        cx: &mut Context<Self>,
    ) {
        let tab_id = TabId(result.origin_tab);
        if self.surface_tab(tab_id).is_none() {
            self.end_conversation_anchor(tab_id);
            self.write_local(cx, |local| local.end_send(tab_id));
            self.session_ui.prompt_errors.remove(&tab_id);
            return;
        }
        match result.status {
            PromptDispatchStatus::Accepted { task_id, run_id } => {
                let was_stopping = self.write_local(cx, |local| {
                    let was_stopping = local.pending_prompts.get(&tab_id).is_some_and(|pending| {
                        matches!(
                            pending.phase,
                            PendingPromptPhase::Stopping { .. }
                                | PendingPromptPhase::CancellingCreate
                        )
                    });
                    let phase = if was_stopping {
                        PendingPromptPhase::Stopping {
                            run_id: Some(run_id),
                        }
                    } else {
                        PendingPromptPhase::Running { run_id }
                    };
                    let pending =
                        local
                            .pending_prompts
                            .entry(tab_id)
                            .or_insert_with(|| PendingPromptState {
                                task_id: None,
                                phase: phase.clone(),
                                restoration: None,
                                retry_queue_item: None,
                            });
                    pending.task_id = Some(task_id);
                    pending.phase = phase;
                    // Only the create result names the task a new session became.
                    if let Some(overlay) = local.pending_task_rows.get_mut(&tab_id) {
                        overlay.target = Some(task_id);
                    }
                    was_stopping
                });
                self.set_tab_run_id(tab_id, task_id, None, cx);
                if self.active_surface_tab().map(|tab| tab.id) == Some(tab_id)
                    && self.task_id_for_tab(tab_id) == Some(task_id)
                {
                    self.session_ui.active_task = Some(task_id);
                }
                self.session_ui.prompt_errors.remove(&tab_id);
                if was_stopping {
                    self.api.request_prompt_cancel(PromptCancelRequest {
                        origin_tab: tab_id.as_uuid(),
                        task_id: Some(task_id),
                        run_id: Some(run_id),
                    });
                }
            }
            PromptDispatchStatus::Failed(error) => {
                self.end_conversation_anchor(tab_id);
                let pending = self.write_local(cx, |local| {
                    local.pending_task_rows.remove(&tab_id);
                    local.pending_prompts.remove(&tab_id)
                });
                if let Some(pending) = pending {
                    if let Some(retry_item) = pending.retry_queue_item.clone() {
                        let key = pending
                            .task_id
                            .or(retry_item.request.task_id)
                            .map(PromptQueueKey::Task)
                            .unwrap_or(PromptQueueKey::Pending(tab_id));
                        self.session_ui.prompt_queues.insert(key, retry_item);
                        self.session_ui.blocked_prompt_queues.insert(key);
                        self.session_ui.prompt_errors.insert(
                            tab_id,
                            if self.locale() == Locale::Ja {
                                format!("送信待ちのメッセージを送れませんでした（{error}）")
                            } else {
                                format!("Queued prompt could not be sent: {error}")
                            },
                        );
                    } else {
                        self.restore_failed_prompt(tab_id, pending.restoration, error, cx);
                    }
                } else {
                    self.session_ui.prompt_errors.insert(tab_id, error);
                }
            }
            PromptDispatchStatus::Cancelled { task_id, run_id: _ } => {
                self.end_conversation_anchor(tab_id);
                self.write_local(cx, |local| local.end_send(tab_id));
                if let Some(task_id) = task_id.or_else(|| self.task_id_for_tab(tab_id)) {
                    self.set_tab_run_id(tab_id, task_id, None, cx);
                }
                self.session_ui.prompt_errors.remove(&tab_id);
            }
            PromptDispatchStatus::CancelFailed {
                task_id,
                run_id,
                error,
            } => {
                self.write_local(cx, |local| {
                    if let Some(pending) = local.pending_prompts.get_mut(&tab_id) {
                        pending.task_id = task_id.or(pending.task_id);
                        pending.phase = if let Some(run_id) = run_id {
                            PendingPromptPhase::Running { run_id }
                        } else {
                            PendingPromptPhase::Creating
                        };
                    }
                });
                self.session_ui.prompt_errors.insert(
                    tab_id,
                    if self.locale() == Locale::Ja {
                        format!("実行を停止できませんでした（{error}）")
                    } else {
                        format!("Failed to stop the run: {error}")
                    },
                );
            }
        }
    }

    pub(super) fn cancel_tab_prompt(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        let action = self.tab_session(tab_id, cx).cancel;
        let task_id = self
            .sessions
            .read(cx)
            .local()
            .pending_prompts
            .get(&tab_id)
            .and_then(|pending| pending.task_id)
            .or_else(|| self.task_id_for_tab(tab_id));
        let (run_id, cancelling_create, request) = match action {
            CancelAction::None => return,
            CancelAction::CancelRun(run_id) => (
                Some(run_id),
                false,
                PromptCancelRequest {
                    origin_tab: tab_id.as_uuid(),
                    task_id,
                    run_id: Some(run_id),
                },
            ),
            CancelAction::CancelCreate(request_id) => (
                None,
                true,
                PromptCancelRequest {
                    origin_tab: request_id,
                    task_id: None,
                    run_id: None,
                },
            ),
        };
        self.write_local(cx, |local| {
            if let Some(pending) = local.pending_prompts.get_mut(&tab_id) {
                pending.phase = if cancelling_create {
                    PendingPromptPhase::CancellingCreate
                } else {
                    PendingPromptPhase::Stopping { run_id }
                };
            } else {
                local.pending_prompts.insert(
                    tab_id,
                    PendingPromptState {
                        task_id,
                        phase: PendingPromptPhase::Stopping { run_id },
                        restoration: None,
                        retry_queue_item: None,
                    },
                );
            }
        });
        self.session_ui.prompt_errors.remove(&tab_id);
        self.api.request_prompt_cancel(request);
        cx.notify();
    }

    pub(super) fn tab_for_prompt_queue_item(&self, item: &PromptQueueItem) -> Option<TabId> {
        let origin_tab = item.request.origin_tab.map(TabId)?;
        if self.surface_tab(origin_tab).is_some() {
            return Some(origin_tab);
        }
        let task_id = item.request.task_id?;
        self.workspace.layout.tabs().into_iter().find_map(|tab| {
            matches!(
                tab.kind,
                TabKind::Session {
                    task_id: Some(candidate),
                    ..
                } if candidate == task_id
            )
            .then_some(tab.id)
        })
    }

    pub(super) fn enqueue_prompt_queue_item(&mut self, key: PromptQueueKey, item: PromptQueueItem) {
        self.session_ui.blocked_prompt_queues.remove(&key);
        self.session_ui.prompt_queues.insert(key, item);
    }

    pub(super) fn dispatch_prompt_queue_item(
        &mut self,
        mut item: PromptQueueItem,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab_id) = self.tab_for_prompt_queue_item(&item) else {
            return false;
        };
        let task_id = self.task_id_for_tab(tab_id).or(item.request.task_id);
        item.request.origin_tab = Some(tab_id.as_uuid());
        item.request.task_id = task_id;
        if task_id.is_some() {
            item.request.create_task_id = None;
            item.request.project_id = None;
            item.request.project_path = None;
        }

        // The local slot only holds a message while task creation is pending.
        // Once promoted, the server owns ordering and idle-turn dispatch even
        // if the first turn has already finished or other messages are queued.
        if let Some(task_id) = task_id {
            self.request_session_queue_command(
                task_id,
                tab_id,
                SessionQueueAction::Queue(Box::new(item.request)),
                PendingQueueCommand::Composed(item.restoration),
            );
            cx.notify();
            return true;
        }

        let create_task_id = TaskId::from_uuid(Uuid::new_v4());
        item.request.create_task_id = Some(create_task_id);
        self.begin_pending_task_overlay(
            tab_id,
            task_id,
            Some(create_task_id),
            item.request.project_id,
            item.request.prompt.clone(),
            cx,
        );
        self.write_local(cx, |local| {
            local.pending_prompts.insert(
                tab_id,
                PendingPromptState {
                    task_id,
                    phase: PendingPromptPhase::Creating,
                    restoration: Some(item.restoration.clone()),
                    retry_queue_item: Some(item.clone()),
                },
            )
        });
        self.begin_conversation_anchor(tab_id);
        self.session_ui.prompt_errors.remove(&tab_id);
        self.api.enqueue_prompt(item.request);
        cx.notify();
        true
    }

    pub(super) fn process_ready_prompt_queues(&mut self, cx: &mut Context<Self>) {
        let ready = self
            .session_ui
            .prompt_queues
            .iter()
            .filter_map(|(key, item)| {
                let send_now_in_flight = self
                    .session_ui
                    .send_now_prompt_items
                    .values()
                    .any(|send_now| send_now.queue_key == *key);
                let tab_id = self.tab_for_prompt_queue_item(item)?;
                prompt_queue_may_auto_dispatch(
                    self.session_ui.blocked_prompt_queues.contains(key),
                    send_now_in_flight,
                    self.tab_is_sending(tab_id, cx),
                    self.task_id_for_tab(tab_id).is_some(),
                )
                .then_some((*key, item.id))
            })
            .collect::<Vec<_>>();
        for (key, item_id) in ready {
            let Some(item) = self.session_ui.prompt_queues.remove(&key) else {
                continue;
            };
            if item.id != item_id || !self.dispatch_prompt_queue_item(item.clone(), cx) {
                self.session_ui.prompt_queues.insert(key, item);
                self.session_ui.blocked_prompt_queues.insert(key);
            }
        }
    }

    pub(super) fn remove_prompt_queue_item(
        &mut self,
        tab_id: TabId,
        item_id: Uuid,
        cx: &mut Context<Self>,
    ) {
        let key = self.prompt_queue_key_for_tab(tab_id);
        if self
            .session_ui
            .prompt_queues
            .get(&key)
            .is_some_and(|item| item.id == item_id)
        {
            self.session_ui.prompt_queues.remove(&key);
            self.session_ui.blocked_prompt_queues.remove(&key);
            cx.notify();
        }
    }

    pub(super) fn send_prompt_queue_item_now(
        &mut self,
        tab_id: TabId,
        item_id: Uuid,
        cx: &mut Context<Self>,
    ) {
        let key = self.prompt_queue_key_for_tab(tab_id);
        let Some(item) = self.session_ui.prompt_queues.remove(&key) else {
            return;
        };
        if item.id != item_id {
            self.session_ui.prompt_queues.insert(key, item);
            return;
        }
        self.session_ui.blocked_prompt_queues.remove(&key);
        match send_now_start(self.tab_is_sending(tab_id, cx)) {
            SendNowStart::DispatchImmediately => {
                if !self.dispatch_prompt_queue_item(item.clone(), cx) {
                    self.session_ui.prompt_queues.insert(key, item);
                    self.session_ui.blocked_prompt_queues.insert(key);
                    cx.notify();
                }
                return;
            }
            SendNowStart::CancelAndPoll => {}
        }

        self.session_ui.send_now_prompt_items.insert(
            item_id,
            SendNowPromptItem {
                queue_key: key,
                item,
                deadline: ShellHost::now(cx).saturating_add(Duration::from_secs(3)),
            },
        );
        self.cancel_tab_prompt(tab_id, cx);
        cx.notify();
        cx.spawn(async move |shell, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let done = shell
                .update(cx, |shell, cx| {
                    shell.poll_prompt_queue_send_now(item_id, cx)
                })
                .unwrap_or(true);
            if done {
                break;
            }
        })
        .detach();
    }

    pub(super) fn poll_prompt_queue_send_now(
        &mut self,
        item_id: Uuid,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(send_now) = self.session_ui.send_now_prompt_items.get(&item_id).cloned() else {
            return true;
        };
        let tab_id = self.tab_for_prompt_queue_item(&send_now.item);
        let is_sending = tab_id.is_some_and(|tab_id| self.tab_is_sending(tab_id, cx));
        match send_now_poll(
            tab_id.is_some(),
            is_sending,
            ShellHost::now(cx) >= send_now.deadline,
        ) {
            SendNowPoll::Wait => false,
            SendNowPoll::Dispatch => {
                let tab_id = tab_id.expect("dispatch requires an available queue tab");
                self.session_ui.send_now_prompt_items.remove(&item_id);
                if !self.dispatch_prompt_queue_item(send_now.item.clone(), cx) {
                    let key = self.prompt_queue_key_for_tab(tab_id);
                    self.session_ui.prompt_queues.insert(key, send_now.item);
                    self.session_ui.blocked_prompt_queues.insert(key);
                    cx.notify();
                }
                true
            }
            SendNowPoll::RestoreBlocked => {
                self.session_ui.send_now_prompt_items.remove(&item_id);
                let key = tab_id
                    .map(|tab_id| self.prompt_queue_key_for_tab(tab_id))
                    .unwrap_or(send_now.queue_key);
                self.session_ui.prompt_queues.insert(key, send_now.item);
                self.session_ui.blocked_prompt_queues.insert(key);
                cx.notify();
                true
            }
        }
    }

    pub(super) fn persist_workspace_ui(&mut self) {
        if self.is_edge() {
            return;
        }
        self.workspace_ui.layouts.insert(
            self.project_persistence_key.clone(),
            self.workspace.layout.clone(),
        );
        self.workspace_ui.chrome = self.workspace.chrome.clone();
        self.workspace_ui_writer.save_project(
            self.project_persistence_key.clone(),
            self.workspace.layout.clone(),
            self.workspace.chrome.clone(),
        );
    }

    /// Sends what `origin_tab`'s composer holds and empties it; `false` when
    /// nothing was sent.
    pub(super) fn submit_tab_composer(
        &mut self,
        origin_tab: TabId,
        text: String,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.dictation.flow.target == Some(origin_tab) {
            if self.dictation.flow.phase == crate::dictation_flow::Phase::Starting {
                self.cancel_dictation(cx);
            } else {
                self.finish_dictation(true, cx);
                return false;
            }
        }
        let mut draft = self
            .stored_draft(origin_tab)
            .unwrap_or_else(|| StoredPromptDraft::plain_text("", self.now_millis()));
        draft.set_text_content(text, self.now_millis());
        let upload_items = self
            .image_uploads
            .get(&origin_tab)
            .cloned()
            .unwrap_or_default();
        if self.focus_tab() == Some(origin_tab) {
            if upload_items
                .iter()
                .any(|item| !matches!(item.status, ImageUploadStatus::Uploaded(_)))
            {
                self.focus_error(T::FocusError, cx);
                return false;
            }
            if let Some(project) = self.focus_new_project() {
                self.send_focus_new(origin_tab, project, draft, &upload_items, cx);
                return false;
            }
        }
        let issues = self.attached_issues(origin_tab).to_vec();
        if !self.submit_prompt(origin_tab, draft, &upload_items, &issues, cx) {
            return false;
        }
        self.clear_sent_composer(origin_tab, cx);
        true
    }

    pub(super) fn clear_sent_composer(&mut self, origin_tab: TabId, cx: &mut Context<Self>) {
        if self.focus_tab() == Some(origin_tab) {
            self.close_focus_bar(true, cx);
        }
        self.composer_drafts.remove(&origin_tab);
        self.image_uploads.remove(&origin_tab);
        self.clear_attached_issues(origin_tab);
        // The sent prompt leaves the composer however it was sent. Deferred,
        // because the composer itself may be the one submitting.
        if let Some(input) = self.composers.get(&origin_tab).cloned() {
            cx.defer(move |cx| input.update(cx, |input, cx| input.set_content("", cx)));
        }
        let key = storage_key(origin_tab);
        self.draft_ui_state.remove(&key);
        self.api.set_ui_value(key, None);
        self.api.request_ui_flush();
    }

    /// Sends a prompt from `origin_tab` without touching that tab's composer,
    /// so callers other than the composer (the conflict tray) leave the
    /// user's draft in place.
    pub(super) fn submit_prompt_draft(
        &mut self,
        origin_tab: TabId,
        draft: StoredPromptDraft,
        upload_items: &[ImageUploadItem],
        cx: &mut Context<Self>,
    ) -> bool {
        self.submit_prompt(origin_tab, draft, upload_items, &[], cx)
    }

    /// Sends a prompt with the issues its composer carries: their context
    /// joins the prompt's context block. Issues alone send the default
    /// instruction under the first issue's title.
    fn submit_prompt(
        &mut self,
        origin_tab: TabId,
        mut draft: StoredPromptDraft,
        upload_items: &[ImageUploadItem],
        issues: &[crate::issues::ProjectIssue],
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((task_id, _selected_run_id)) =
            self.surface_tab(origin_tab)
                .and_then(|tab| match &tab.kind {
                    TabKind::Session { task_id, run_id } => Some((*task_id, *run_id)),
                    TabKind::Overview => Some((None, None)),
                    _ => None,
                })
        else {
            return false;
        };
        if task_id
            .and_then(|id| self.cloud.notices.get(&id))
            .is_some_and(|notice| {
                matches!(
                    notice.view(),
                    crate::cloud_sessions::NoticeView::Waiting { .. }
                )
            })
        {
            return false;
        }
        let waiting = task_id.map_or(0, |task_id| self.api.session_queue(task_id).len());
        let intent = domain_rules::queue::composer_submit_intent(
            task_id.is_some(),
            self.tab_is_sending(origin_tab, cx),
            waiting,
        );
        tracing::debug!(target: "composer", tab = %origin_tab, ?task_id, ?intent, text_bytes = draft.text_content().len(), "prompt submission evaluated");
        if intent == ComposerSubmitIntent::Hold {
            return false;
        }
        if !self.composer_destination_available(origin_tab, cx) {
            self.session_ui
                .prompt_errors
                .insert(origin_tab, self.text(T::WorkspaceNotSetError).to_string());
            cx.notify();
            return false;
        }
        // The original send handler checks editor emptiness before building an
        // image-aware payload, so images by themselves cannot start a run.
        let issues_only = draft.is_empty() && !issues.is_empty();
        if issues_only {
            draft.set_text_content(
                crate::issues::default_instruction(self.locale()),
                self.now_millis(),
            );
        }
        if draft.is_empty() {
            return false;
        }
        if upload_items.iter().any(|item| {
            matches!(
                item.status,
                ImageUploadStatus::Uploading | ImageUploadStatus::WaitingForRuns
            )
        }) {
            return false;
        }
        let uploaded_images = upload_items
            .iter()
            .filter_map(|item| match &item.status {
                ImageUploadStatus::Uploaded(image) => {
                    Some((item.name.clone(), image.file_path.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let image_ids = upload_items
            .iter()
            .filter_map(|item| match &item.status {
                ImageUploadStatus::Uploaded(image) => Some(image.id),
                _ => None,
            })
            .collect::<Vec<_>>();
        let Some(mut prepared) = draft.prepare_with_images(&uploaded_images) else {
            return false;
        };
        prepared.prompt = crate::issues::attach_issue_context(&prepared.prompt, issues);
        // Capture the same per-composer destination used by the availability
        // gate and execution tray before promoting a draft into a real tab.
        let destination = self.composer_project_context(origin_tab, cx);
        self.promote_empty_pane_draft(origin_tab);
        self.force_conversation_to_bottom(origin_tab, cx);
        let title = match issues.first().filter(|_| issues_only) {
            Some(issue) => infer_task_title(&crate::issues::issue_title(issue), self.utc_now()),
            None => infer_task_title(&draft.text_content(), self.utc_now()),
        };
        let optimistic = [
            server_contract::image_lines(
                uploaded_images
                    .iter()
                    .map(|(name, path)| (name.as_str(), path.as_str())),
            ),
            Some(draft.visible_text()),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
        let (project_id, project_path) = if task_id.is_none() {
            destination
        } else {
            (None, None)
        };
        let executor_profile_id = self.profile_for_tab(origin_tab, cx).cloned();
        let (use_worktree, target_branch) = self.execution_payload(origin_tab);
        let request = QueuedPrompt {
            origin_tab: Some(origin_tab.as_uuid()),
            task_id,
            create_task_id: None,
            project_id,
            project_path,
            title,
            prompt: prepared.prompt,
            context_refs: prepared.context_refs,
            selected_skill_ids: prepared.selected_skill_ids,
            image_ids: (!image_ids.is_empty()).then_some(image_ids),
            mode: composer_task_message_mode(
                self.selected_run_id_for_tab(origin_tab, cx),
                self.task_runs_loading_for_tab(origin_tab, cx),
            ),
            executor_profile_id,
            use_worktree,
            target_branch,
            execution_location: self.cloud_submission_location(origin_tab, cx),
        };
        let restoration = PromptRestoration {
            draft: draft.clone(),
            optimistic: optimistic.clone(),
        };
        match (intent, task_id) {
            (ComposerSubmitIntent::Hold, _) => return false,
            (ComposerSubmitIntent::Queue, Some(task_id)) => {
                self.request_session_queue_command(
                    task_id,
                    origin_tab,
                    SessionQueueAction::Queue(Box::new(request)),
                    PendingQueueCommand::Composed(restoration),
                );
            }
            (ComposerSubmitIntent::Queue, _) => {
                let queue_key = self.prompt_queue_key_for_tab(origin_tab);
                self.enqueue_prompt_queue_item(
                    queue_key,
                    PromptQueueItem {
                        id: Uuid::new_v4(),
                        created_at: self.now_millis(),
                        label: draft.visible_text(),
                        request,
                        restoration,
                    },
                );
            }
            (ComposerSubmitIntent::Send, _) => {
                let mut request = request;
                let create_task_id = task_id.is_none().then(|| TaskId::from_uuid(Uuid::new_v4()));
                request.create_task_id = create_task_id;
                self.begin_pending_task_overlay(
                    origin_tab,
                    task_id,
                    create_task_id,
                    request.project_id,
                    request.prompt.clone(),
                    cx,
                );
                self.write_local(cx, |local| {
                    local.pending_prompts.insert(
                        origin_tab,
                        PendingPromptState {
                            task_id,
                            phase: PendingPromptPhase::Creating,
                            restoration: Some(restoration),
                            retry_queue_item: None,
                        },
                    )
                });
                self.begin_conversation_anchor(origin_tab);
                self.api.enqueue_prompt(request);
            }
        }
        self.session_ui.prompt_errors.remove(&origin_tab);
        self.composer_popovers.remove(&origin_tab);
        self.composer_tools_menu = None;
        self.runtime_menu = None;
        self.execution_menu = None;
        self.conflict_menu = None;
        self.recompute_conversation_find(origin_tab, cx);
        cx.notify();
        true
    }

    pub(super) fn retry_conversation_turn(
        &mut self,
        origin_tab: TabId,
        prompt: &str,
        cx: &mut Context<Self>,
    ) {
        if self.tab_is_sending(origin_tab, cx) {
            return;
        }
        let Some(task_id) = self.task_id_for_tab(origin_tab) else {
            return;
        };
        let draft = StoredPromptDraft::plain_text(prompt, self.now_millis());
        let optimistic = prompt.to_string();
        let (use_worktree, target_branch) = self.execution_payload(origin_tab);
        let request = QueuedPrompt {
            origin_tab: Some(origin_tab.as_uuid()),
            task_id: Some(task_id),
            create_task_id: None,
            project_id: None,
            project_path: None,
            title: infer_task_title(prompt, self.utc_now()),
            prompt: prompt.to_string(),
            context_refs: Vec::new(),
            selected_skill_ids: Vec::new(),
            image_ids: None,
            // The original malformed/error retry explicitly bypasses the
            // new-attempt selection and always continues the existing task.
            mode: backend_protocol::TaskMessageMode::Auto,
            executor_profile_id: self.profile_for_tab(origin_tab, cx).cloned(),
            use_worktree,
            target_branch,
            execution_location: self.cloud_submission_location(origin_tab, cx),
        };
        self.begin_pending_task_overlay(
            origin_tab,
            Some(task_id),
            None,
            None,
            prompt.to_string(),
            cx,
        );
        self.write_local(cx, |local| {
            local.pending_prompts.insert(
                origin_tab,
                PendingPromptState {
                    task_id: Some(task_id),
                    phase: PendingPromptPhase::Creating,
                    restoration: Some(PromptRestoration { draft, optimistic }),
                    retry_queue_item: None,
                },
            )
        });
        self.begin_conversation_anchor(origin_tab);
        self.session_ui.prompt_errors.remove(&origin_tab);
        self.api.enqueue_prompt(request);
        self.force_conversation_to_bottom(origin_tab, cx);
        self.recompute_conversation_find(origin_tab, cx);
        cx.notify();
    }

    pub(super) fn open_session(&mut self, task_id: TaskId, title: String, cx: &mut Context<Self>) {
        self.ensure_session_timeline(task_id, cx);
        if let Some((tab_id, _)) = self.pending_task_route(task_id, cx) {
            let pane_id = self.workspace.layout.leaves().into_iter().find_map(|pane| {
                pane.tabs
                    .iter()
                    .any(|tab| tab.id == tab_id)
                    .then_some(pane.id)
            });
            if let Some(pane_id) = pane_id {
                self.activate_tab(pane_id, tab_id, cx);
                return;
            }
            if !self
                .sessions
                .read(cx)
                .backend_tasks()
                .iter()
                .any(|task| task.id == task_id)
            {
                return;
            }
        }
        if let Some(project_id) = self
            .sessions
            .read(cx)
            .display_task(task_id)
            .map(|task| task.project_id)
        {
            let active_project_id = self
                .workspace
                .active_project()
                .and_then(|project| project.server_project_id);
            if active_project_id != Some(project_id) {
                if let Some(project) = self
                    .sessions
                    .read(cx)
                    .backend_projects()
                    .iter()
                    .find(|project| project.id == project_id)
                    .cloned()
                {
                    self.switch_to_project(project.id, project.git_repo_path, cx);
                }
            }
        }
        let result = self.workspace.layout.open_tab(
            TabKind::Session {
                task_id: Some(task_id),
                run_id: None,
            },
            OpenTabOptions {
                title: Some(title),
                ..OpenTabOptions::default()
            },
        );
        self.ensure_composer(result.tab_id, cx);
        self.land_on_latest_prompt(result.tab_id, cx);
        self.defer_restore_focus(cx);
        self.sync_cloud(cx);
        self.sync_execution_options(cx);
        self.session_ui.active_task = Some(task_id);
        self.sync_directory_ui(cx);
        self.api.select_task(task_id);
        self.mark_active_terminal_viewed(cx);
        self.persist_workspace_ui();
        cx.notify();
    }

    pub(super) fn open_conversation_file_path(
        &mut self,
        path: String,
        task_run_id: Option<backend_protocol::RunId>,
        cx: &mut Context<Self>,
    ) {
        if self.is_edge() {
            self.edge_open_file(path, task_run_id, cx);
            return;
        }
        let original_path = path.clone();
        let (line, column) = conversation_file_position(&path);
        let path = strip_file_line_column_suffix(path.trim());
        if path.is_empty() {
            return;
        }
        let system_path = std::path::Path::new(&path);
        if system_path.is_absolute() {
            let scope = task_run_id
                .and_then(|run| self.run_by_id(run, cx).map(|run| run.task_id))
                .map(backend_protocol::PathProbeScope::Task)
                .or_else(|| {
                    self.active_server_project_id()
                        .map(backend_protocol::PathProbeScope::Project)
                });
            if let (Some(scope), Some(backend)) = (scope, self.backend()) {
                let probe_path = path.clone();
                cx.spawn(async move |shell, cx| {
                    let probe = backend
                        .probe_workspace_paths(scope, vec![probe_path.clone()])
                        .await
                        .ok()
                        .and_then(|probes| probes.results.into_iter().next());
                    let _ = shell.update(cx, |shell, cx| {
                        if probe.as_ref().and_then(|p| p.kind.as_deref()) == Some("directory") {
                            shell.open_in_application(
                                probe_path,
                                crate::open_in::OpenInAppId::FileManager,
                                |_, _, _| {},
                                cx,
                            );
                        } else if let Some(document) = probe
                            .as_ref()
                            .filter(|_| shell.platform() != ui_core::host::Platform::Web)
                            .and_then(crate::open_target::external_conversation_document)
                        {
                            shell.open_external_file(
                                document,
                                |shell, error, cx| shell.show_toast(error, true, cx),
                                cx,
                            );
                        } else {
                            shell.open_conversation_file_target(
                                probe_path,
                                line,
                                column,
                                task_run_id,
                                cx,
                            );
                        }
                    });
                })
                .detach();
                return;
            }
        }
        if !system_path.is_absolute() {
            let scope = task_run_id
                .map(backend_protocol::WorkspaceScope::Run)
                .or_else(|| {
                    self.active_server_project_id()
                        .map(backend_protocol::WorkspaceScope::Project)
                });
            if let Some(resource) =
                scope.and_then(|scope| FileResourceKey::new(scope, path.clone()))
            {
                self.api
                    .request_editor_link_search(resource, original_path, path, false);
                return;
            }
        }
        self.open_conversation_file_target(path, line, column, task_run_id, cx);
    }

    /// Opens a conversation file reference that names a file, at its line
    /// and column when it has them.
    fn open_conversation_file_target(
        &mut self,
        path: String,
        line: Option<usize>,
        column: Option<usize>,
        task_run_id: Option<backend_protocol::RunId>,
        cx: &mut Context<Self>,
    ) {
        let (path, task_run_id) = self.resolve_conversation_file_target(path, task_run_id, cx);
        if let (Some(line), Some(resource)) = (line, self.file_resource(&path, task_run_id)) {
            if let Some(column) = column {
                self.file_reveal_columns
                    .borrow_mut()
                    .insert(resource.clone(), column);
            } else {
                self.file_reveal_columns.borrow_mut().remove(&resource);
            }
            self.file_reveal_lines.borrow_mut().insert(resource, line);
        }
        if let Some(scope) = task_run_id
            .map(backend_protocol::WorkspaceScope::Run)
            .or_else(|| {
                self.active_server_project_id()
                    .map(backend_protocol::WorkspaceScope::Project)
            })
        {
            self.open_workspace_file(scope, path, cx);
            return;
        }
        self.workspace.layout.open_tab(
            TabKind::File { path, task_run_id },
            OpenTabOptions::default(),
        );
        self.ensure_open_file_images(cx);
        self.persist_workspace_ui();
        cx.notify();
    }

    pub(super) fn open_new_session_tab(&mut self, cx: &mut Context<Self>) {
        let pane_id = self.workspace.layout.focused_pane_id;
        self.open_new_session_in_pane(pane_id, cx);
    }

    pub(super) fn open_browser_tab(&mut self, url: String, cx: &mut Context<Self>) {
        self.workspace.layout.open_tab(
            TabKind::Browser {
                browser_id: Some(BrowserViewId::new()),
                url: Some(url),
            },
            OpenTabOptions::default(),
        );
        self.ensure_browser_sessions(cx);
        self.persist_workspace_ui();
        cx.notify();
    }

    pub(super) fn open_terminal_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The host starts it in its default folder when the project's is
        // unknown or gone.
        let cwd = self
            .workspace
            .active_project()
            .map(|project| project.root.clone())
            .unwrap_or_default();
        let terminal_id = Uuid::new_v4();
        self.workspace.layout.open_tab(
            TabKind::Terminal {
                terminal_id,
                cwd: cwd.to_string_lossy().into_owned(),
            },
            OpenTabOptions::default(),
        );
        let session = Self::build_terminal_session(
            self.host.clone(),
            self.terminal_snapshot_directory.as_deref(),
            terminal_id,
            &cwd.to_string_lossy(),
            &self.settings_state.app_settings.shell,
            self.locale(),
            cx,
        );
        session.update(cx, |session, cx| session.focus(window, cx));
        self.terminal_sessions.insert(terminal_id, session);
        self.persist_workspace_ui();
        cx.notify();
    }

    pub(super) fn open_general_chat(&mut self, cx: &mut Context<Self>) {
        if self.session_ui.general_chat_pending {
            return;
        }
        // Always go through the ensure endpoint: several general projects can
        // exist (one per legacy chats root), and only the backend knows which
        // one is keyed on the current chats root. Picking any general project
        // from the local list could root new chats in a stale directory.
        self.session_ui.general_chat_pending = true;
        self.api.request_general_chat();
        cx.notify();
    }

    pub(super) fn open_new_session_in_pane(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        self.open_session_draft(pane_id, false, cx);
    }

    pub(super) fn open_session_draft(
        &mut self,
        pane_id: PaneId,
        fresh: bool,
        cx: &mut Context<Self>,
    ) {
        let draft = self
            .empty_pane_drafts
            .get(&pane_id)
            .or_else(|| {
                (!fresh)
                    .then(|| self.empty_pane_drafts.values().next())
                    .flatten()
            })
            .map(|tab| tab.id);
        if let Some(id) = draft {
            let has_content = self
                .composers
                .get(&id)
                .is_some_and(|input| !input.read(cx).is_empty())
                || self.stored_draft(id).is_some_and(|draft| !draft.is_empty());
            if !fresh || has_content {
                self.promote_empty_pane_draft(id);
            } else {
                self.empty_pane_drafts.retain(|_, tab| tab.id != id);
            }
        }
        let reusable = (!fresh).then(|| self.unsent_session_draft(cx)).flatten();
        let tab_id = if let Some((draft_pane, tab_id)) = reusable {
            self.workspace.layout.activate_tab(draft_pane, tab_id);
            tab_id
        } else {
            self.workspace
                .layout
                .open_tab(
                    TabKind::Session {
                        task_id: None,
                        run_id: None,
                    },
                    OpenTabOptions {
                        target_pane_id: Some(pane_id),
                        fresh_session: true,
                        ..OpenTabOptions::default()
                    },
                )
                .tab_id
        };
        self.ensure_composer(tab_id, cx);
        self.defer_restore_focus(cx);
        self.sync_cloud(cx);
        self.sync_execution_options(cx);
        self.session_ui.active_task = None;
        self.persist_workspace_ui();
        cx.notify();
    }

    /// Whether `tab` is a `New session` draft that can still take a first
    /// prompt. A tab whose prompt was sent keeps the draft kind until the
    /// backend names its task, but it is a session in creation, so starting
    /// a new session must not reuse it.
    pub(super) fn is_unsent_session_draft(&self, tab: &Tab, cx: &App) -> bool {
        matches!(tab.kind, TabKind::Session { task_id: None, .. })
            && !self
                .sessions
                .read(cx)
                .local()
                .pending_prompts
                .contains_key(&tab.id)
    }

    /// The `New session` tab to bring forward instead of opening another,
    /// preferring the focused one.
    fn unsent_session_draft(&self, cx: &App) -> Option<(PaneId, TabId)> {
        let layout = &self.workspace.layout;
        let focused = layout.focused_leaf();
        focused
            .active_tab()
            .filter(|tab| self.is_unsent_session_draft(tab, cx))
            .map(|tab| (focused.id, tab.id))
            .or_else(|| {
                layout.leaves().into_iter().find_map(|leaf| {
                    leaf.tabs
                        .iter()
                        .find(|tab| self.is_unsent_session_draft(tab, cx))
                        .map(|tab| (leaf.id, tab.id))
                })
            })
    }

    pub(super) fn apply_general_chat_result(
        &mut self,
        result: Result<backend_protocol::Project, String>,
        cx: &mut Context<Self>,
    ) {
        if !self.session_ui.general_chat_pending {
            return;
        }
        self.session_ui.general_chat_pending = false;
        match result {
            Ok(general) => {
                if !self
                    .sessions
                    .read(cx)
                    .backend_projects()
                    .iter()
                    .any(|project| project.id == general.id)
                {
                    let general = general.clone();
                    self.sessions
                        .update(cx, |sessions, cx| sessions.upsert_project(general, cx));
                }
                if self.is_edge() {
                    // The edge shows new chats as a card, not a workspace tab.
                    if self.edge.panel == crate::edge::model::Panel::NewSession(None) {
                        self.edge_new_session(Some(general.id.to_string()), cx);
                    }
                    return;
                }
                self.switch_to_project(general.id, general.git_repo_path, cx);
                self.open_new_session_tab(cx);
            }
            Err(error) => {
                tracing::warn!(target: "backend", %error, "failed to open general chat");
                cx.notify();
            }
        }
    }

    pub(super) fn apply_task_fork_result(
        &mut self,
        result: crate::services::TaskForkResult,
        cx: &mut Context<Self>,
    ) {
        match result.result {
            Ok(response) => {
                let task = response.task;
                self.open_session(task.id, task.title, cx);
            }
            Err(error) => {
                self.show_toast(
                    if error.trim().is_empty() {
                        self.text(T::ForkFailed).to_string()
                    } else {
                        error
                    },
                    true,
                    cx,
                );
            }
        }
    }

    pub(super) fn active_project_destination(
        &self,
        cx: &App,
    ) -> (Option<backend_protocol::ProjectId>, Option<String>) {
        resolve_active_project_destination(
            self.workspace.active_project(),
            &self.project_persistence_key,
            self.sessions.read(cx).project_paths(),
        )
    }

    /// Remember the surface the window is showing. The render pass hands the
    /// current location over on every frame, so every path that opens or
    /// activates a tab feeds the history without having to know it exists.
    pub(super) fn record_navigation_location(&mut self) {
        let Some(tab_id) = self.active_surface_tab().map(|tab| tab.id) else {
            return;
        };
        let entry = NavigationEntry::new(self.project_persistence_key.clone(), tab_id);
        if self.navigation_landing {
            if self.workspace.navigation.current() != Some(&entry) {
                self.workspace.navigation.start_at(entry);
            }
        } else {
            self.workspace.navigation.visit(entry);
        }
    }

    /// The window opens at a route: the history starts at what the route
    /// opens, until the first input makes the next surface a step.
    pub(crate) fn land_at_route(&mut self) {
        self.navigation_landing = true;
        self.workspace.navigation = Default::default();
    }

    /// Input arrived: from now on surfaces are visited as steps.
    pub(super) fn end_route_landing(&mut self) {
        self.navigation_landing = false;
    }

    fn backend_project_for_key<'a>(
        &self,
        key: &str,
        cx: &'a App,
    ) -> Option<&'a backend_protocol::Project> {
        self.sessions.read(cx).backend_project_at(Path::new(key))
    }

    /// Whether a history entry still names a surface this window can restore.
    /// Tabs of the active project are held against the live layout; other
    /// projects are held against their persisted layout, and only count while
    /// the backend still knows the project.
    fn navigation_entry_is_live(&self, entry: &NavigationEntry, cx: &App) -> bool {
        if entry.project_key == self.project_persistence_key {
            return self.surface_tab(entry.tab).is_some();
        }
        self.backend_project_for_key(&entry.project_key, cx)
            .is_some()
            && self
                .workspace_ui
                .layouts
                .get(&entry.project_key)
                .is_some_and(|layout| layout.tab(entry.tab).is_some())
    }

    /// The window-level history shortcuts: the bracket pair every macOS app
    /// uses, and the alt-arrows Windows and Linux users reach for.
    pub(super) fn handle_navigation_shortcut(
        &mut self,
        key: &str,
        modifiers: gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let bracket = modifiers.secondary(cx) && !modifiers.shift && !modifiers.alt;
        let arrow = self.platform() != ui_core::host::Platform::Mac
            && modifiers.alt
            && !modifiers.secondary(cx)
            && !modifiers.shift;
        let back = (bracket && key == "[") || (arrow && key == "left");
        let forward = (bracket && key == "]") || (arrow && key == "right");
        if !back && !forward {
            return false;
        }
        if back {
            self.navigate_back(cx);
        } else {
            self.navigate_forward(cx);
        }
        window.prevent_default();
        cx.stop_propagation();
        true
    }

    pub(super) fn can_navigate_back(&self, cx: &App) -> bool {
        self.workspace
            .navigation
            .back_target(|entry| self.navigation_entry_is_live(entry, cx))
            .is_some()
    }

    pub(super) fn can_navigate_forward(&self, cx: &App) -> bool {
        self.workspace
            .navigation
            .forward_target(|entry| self.navigation_entry_is_live(entry, cx))
            .is_some()
    }

    pub(super) fn navigate_back(&mut self, cx: &mut Context<Self>) {
        let target = self
            .workspace
            .navigation
            .back_target(|entry| self.navigation_entry_is_live(entry, cx));
        self.restore_navigation_entry(target, cx);
    }

    pub(super) fn navigate_forward(&mut self, cx: &mut Context<Self>) {
        let target = self
            .workspace
            .navigation
            .forward_target(|entry| self.navigation_entry_is_live(entry, cx));
        self.restore_navigation_entry(target, cx);
    }

    /// Put the window back on a visited surface, switching projects first when
    /// the surface belongs to another one. The cursor only moves once the
    /// surface is reachable, so a step that cannot land leaves the history
    /// where it was.
    fn restore_navigation_entry(&mut self, target: Option<usize>, cx: &mut Context<Self>) {
        let Some(index) = target else {
            return;
        };
        let Some(entry) = self.workspace.navigation.entry(index).cloned() else {
            return;
        };
        if entry.project_key != self.project_persistence_key {
            let Some((project_id, git_repo_path)) = self
                .backend_project_for_key(&entry.project_key, cx)
                .map(|project| (project.id, project.git_repo_path.clone()))
            else {
                return;
            };
            self.switch_to_project(project_id, git_repo_path, cx);
        }
        let Some(pane_id) = self.workspace.layout.pane_of(entry.tab) else {
            return;
        };
        self.workspace.navigation.jump_to(index);
        self.activate_tab(pane_id, entry.tab, cx);
    }

    pub(super) fn focus_pane(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        if self.workspace.layout.focus_pane(pane_id) {
            self.sync_active_task_from_tab(cx);
            self.persist_workspace_ui();
            cx.notify();
        }
    }

    pub(super) fn open_project(
        &mut self,
        project_id: backend_protocol::ProjectId,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .find(|project| project.id == project_id && !project.git_repo_path.is_empty())
            .cloned()
        else {
            return;
        };

        self.switch_to_project(project.id, project.git_repo_path, cx);
        self.show_project_overview(cx);
        self.sync_active_task_from_tab(cx);
        self.defer_restore_focus(cx);
        self.persist_workspace_ui();
        cx.notify();
    }

    /// Mount the overview together with its composer, just as restored session
    /// tabs are mounted. Every navigation entry point needs the same lifecycle.
    pub(super) fn show_project_overview(&mut self, cx: &mut Context<Self>) {
        crate::open_projects::land_on_overview(&mut self.workspace.layout);
        if let Some(id) = self.workspace.layout.active_tab().map(|tab| tab.id) {
            self.ensure_composer(id, cx);
        }
    }

    pub(super) fn switch_to_project(
        &mut self,
        project_id: backend_protocol::ProjectId,
        git_repo_path: String,
        cx: &mut Context<Self>,
    ) {
        self.sessions.read(cx).project_paths().prepare(
            self.sessions.read(cx).backend_projects(),
            [Path::new(&git_repo_path)],
        );
        if let Some(project) = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .find(|project| project.id == project_id)
            .cloned()
        {
            self.register_open_project(&project);
            self.remember_recent_project(&project);
        }
        if self
            .workspace
            .active_project()
            .and_then(|project| project.server_project_id)
            == Some(project_id)
        {
            if self.metrics.is_enabled() {
                self.metrics.mark("project_layout_applied_ms");
            }
            return;
        }
        for tab in self.workspace.layout.tabs() {
            self.remember_session_scroll(tab.id);
        }
        self.persist_workspace_ui();
        let internal_id = self
            .workspace
            .projects
            .iter()
            .find(|candidate| candidate.server_project_id == Some(project_id))
            .map(|candidate| candidate.project_id)
            .unwrap_or_else(|| {
                let candidate = ::workspace::ProjectState::from_server(
                    project_id,
                    std::path::PathBuf::from(&git_repo_path),
                );
                let id = candidate.project_id;
                self.workspace.projects.push(candidate);
                id
            });
        self.pane_maximized = false;
        self.empty_pane_drafts.clear();
        self.workspace.active_project = Some(internal_id);
        self.project_persistence_key = git_repo_path;
        self.lifecycle(
            ui_core::host::Lifecycle::SetWindowWorkspace {
                workspace: Some(self.project_persistence_key.clone()),
            },
            cx,
        );
        self.workspace.layout = crate::open_projects::resource_layout(
            self.workspace_ui.layouts.get(&self.project_persistence_key),
        );
        self.prune_closed_tab_state(cx);
        for tab_id in self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .filter(|tab| matches!(tab.kind, TabKind::Overview | TabKind::Session { .. }))
            .map(|tab| tab.id)
            .collect::<Vec<_>>()
        {
            self.ensure_composer(tab_id, cx);
        }
        for (tab, task) in self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .filter_map(|tab| match tab.kind {
                TabKind::Session {
                    task_id: Some(task),
                    ..
                } => Some((tab.id, task)),
                _ => None,
            })
            .collect::<Vec<_>>()
        {
            self.restore_session_scroll(tab, task);
        }
        self.sync_cloud(cx);
        self.sync_execution_options(cx);
        self.session_ui.active_task = None;
        if self.metrics.is_enabled() {
            self.metrics.mark("project_layout_applied_ms");
        }
        self.persist_workspace_ui();
        cx.notify();
    }

    pub(super) fn register_open_project(&mut self, project: &backend_protocol::Project) {
        let next =
            crate::open_projects::sync_route_project(&self.session_ui.open_project_tabs, project);
        if next == self.session_ui.open_project_tabs {
            return;
        }
        self.session_ui.open_project_tabs = next;
        self.store_open_projects();
    }

    /// Persists the open-project list, once the stored one has been read (a
    /// write before then would replace it with a partial list).
    fn store_open_projects(&mut self) {
        if !self.drafts_hydrated {
            return;
        }
        let value = serde_json::to_value(&self.session_ui.open_project_tabs)
            .expect("open project tabs are serializable");
        self.draft_ui_state
            .insert(crate::open_projects::STORAGE_KEY.into(), value.clone());
        self.api
            .set_ui_value(crate::open_projects::STORAGE_KEY.into(), Some(value));
    }

    /// Projects that sessions started in without being open here join the
    /// sidebar, unless the user removed them before the session began. So do
    /// projects registered since the window last looked (`chro project add`);
    /// on the first look, every project already listed counts as seen.
    pub(super) fn admit_session_projects(&mut self, cx: &App) {
        if !self.drafts_hydrated {
            return;
        }
        let removals = crate::open_projects::read_removals(&self.draft_ui_state);
        let projects = self.sessions.read(cx).backend_projects();
        let next = crate::open_projects::admit_sessions(
            &self.session_ui.open_project_tabs,
            &removals,
            projects,
            self.sessions.read(cx).backend_tasks(),
        );
        let stored_through = crate::open_projects::read_admitted_through(&self.draft_ui_state);
        let (next, through) = crate::open_projects::admit_new_projects(
            &next,
            &removals,
            projects,
            stored_through.unwrap_or_else(|| self.utc_now()),
        );
        if stored_through != Some(through) {
            let value = serde_json::Value::String(through.to_rfc3339());
            self.draft_ui_state.insert(
                crate::open_projects::ADMITTED_THROUGH_KEY.into(),
                value.clone(),
            );
            self.api.set_ui_value(
                crate::open_projects::ADMITTED_THROUGH_KEY.into(),
                Some(value),
            );
        }
        if next != self.session_ui.open_project_tabs {
            self.session_ui.open_project_tabs = next;
            self.store_open_projects();
        }
    }

    pub(super) fn remember_recent_project(&mut self, project: &backend_protocol::Project) {
        if project.is_general || project.git_repo_path.trim().is_empty() {
            return;
        }
        let recent = crate::project_history::touch_shared(
            &self.draft_ui_state,
            &project.git_repo_path,
            crate::project_history::RecentWorkspaceMeta {
                project_id: Some(project.id.to_string()),
                project_slug: project.slug.clone(),
                project_name: Some(project.name.clone()),
            },
            self.now_millis(),
        );
        let value = serde_json::to_value(&recent).expect("recent projects serialize");
        self.draft_ui_state
            .insert(crate::project_history::STORAGE_KEY.into(), value.clone());
        self.api
            .set_ui_value(crate::project_history::STORAGE_KEY.into(), Some(value));
    }

    fn resolve_startup_workspace(&mut self, cx: &mut Context<Self>) {
        if self.is_edge() {
            return;
        }
        if self.startup_workspace_resolved
            || !self.drafts_hydrated
            || self.settings_state.onboarding.open
        {
            return;
        }
        self.startup_workspace_resolved = true;
        if self.metrics.is_enabled() {
            self.metrics.mark("startup_workspace_selection_resolved_ms");
        }
        if self.workspace.active_project().is_some()
            || self.initial_route_path.is_some()
            || self.initial_workspace_path.is_some()
            || !self.pending_deep_links.is_empty()
            || crate::deep_link::has_pending_urls()
        {
            return;
        }
        if let Some(path) = crate::project_history::startup_path(&self.draft_ui_state, false) {
            self.reopening_workspace = true;
            self.request_project_path(path, cx);
        }
    }

    pub(super) fn surface_tab(&self, tab_id: TabId) -> Option<&Tab> {
        self.workspace
            .layout
            .tab(tab_id)
            .or_else(|| self.empty_pane_drafts.values().find(|tab| tab.id == tab_id))
            .or_else(|| {
                self.session_cards
                    .surfaces
                    .values()
                    .find(|s| s.tab.id == tab_id)
                    .map(|s| &s.tab)
            })
            .or_else(|| {
                self.session_cards
                    .side_panel
                    .tab
                    .as_ref()
                    .filter(|tab| tab.id == tab_id)
            })
    }

    pub(super) fn surface_tabs(&self) -> Vec<&Tab> {
        self.workspace
            .layout
            .tabs()
            .into_iter()
            .chain(self.empty_pane_drafts.values())
            .chain(self.session_cards.surfaces.values().map(|s| &s.tab))
            .chain(self.session_cards.side_panel.tab.iter())
            .collect()
    }

    pub(super) fn active_surface_tab(&self) -> Option<&Tab> {
        self.workspace.layout.active_tab().or_else(|| {
            self.empty_pane_drafts
                .get(&self.workspace.layout.focused_pane_id)
        })
    }

    pub(super) fn ensure_empty_pane_composers(&mut self, cx: &mut Context<Self>) {
        if self.workspace.active_project().is_none() {
            return;
        }
        let panes = self
            .workspace
            .layout
            .leaves()
            .into_iter()
            .filter(|leaf| leaf.tabs.is_empty())
            .map(|leaf| leaf.id)
            .collect::<HashSet<_>>();
        self.empty_pane_drafts
            .retain(|pane, _| panes.contains(pane));
        for pane in panes {
            let tab = self
                .empty_pane_drafts
                .entry(pane)
                .or_insert_with(|| crate::workspace_shell::empty_pane_draft(pane));
            let id = tab.id;
            self.ensure_composer(id, cx);
        }
    }

    fn promote_empty_pane_draft(&mut self, tab_id: TabId) {
        let pane = self
            .empty_pane_drafts
            .iter()
            .find_map(|(pane, tab)| (tab.id == tab_id).then_some(*pane));
        if let Some(pane) = pane {
            let tab = self
                .empty_pane_drafts
                .remove(&pane)
                .expect("draft pane exists");
            self.workspace.layout.insert_tab(pane, tab);
        }
    }

    pub(super) fn request_project_path(&mut self, path: String, cx: &mut Context<Self>) {
        let path = path.trim().to_string();
        if path.is_empty() || self.project_open_pending.is_some() {
            return;
        }
        self.project_open_pending = Some(path.clone());
        self.project_open_error = None;
        self.api.request_project_open(path);
        cx.notify();
    }

    pub(super) fn apply_project_open_result(
        &mut self,
        result: crate::services::ProjectOpenResult,
        cx: &mut Context<Self>,
    ) {
        if self.project_open_pending.as_deref() != Some(result.path.as_str()) {
            return;
        }
        self.project_open_pending = None;
        let reopening = std::mem::take(&mut self.reopening_workspace);
        match result.result {
            Ok(project) => {
                let opened = project.clone();
                self.sessions
                    .update(cx, |sessions, cx| sessions.upsert_project(opened, cx));
                self.project_switcher_open = false;
                self.project_open_error = None;
                if self.settings_state.onboarding.workspace_open_pending {
                    self.settings_state.onboarding.workspace_open_pending = false;
                    self.complete_onboarding(cx);
                }
                self.open_project(project.id, cx);
            }
            Err(error) => {
                self.project_open_error = Some(if reopening {
                    self.text(T::WorkspaceReopenFailed).into()
                } else {
                    error.clone()
                });
                if self.settings_state.onboarding.workspace_open_pending {
                    self.settings_state.onboarding.workspace_open_pending = false;
                    self.settings_state.onboarding.error = Some(error);
                }
                cx.notify();
            }
        }
    }

    /// Ask for the workspace folder with the platform folder dialog.
    pub(super) fn choose_workspace_folder(&mut self, cx: &mut Context<Self>) {
        self.project_switcher_open = false;
        if self.workspace_folder_prompt_open {
            return;
        }
        self.workspace_folder_prompt_open = true;
        let reply = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(self.text(T::WorkspaceOpenFolder).into()),
        });
        cx.spawn(async move |shell, cx| {
            let choice = crate::workspace_shell::workspace_folder_choice(reply.await);
            let _ = shell.update(cx, |shell, cx| {
                shell.apply_workspace_folder_choice(choice, cx)
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_workspace_folder_choice(
        &mut self,
        choice: crate::workspace_shell::WorkspaceFolderChoice,
        cx: &mut Context<Self>,
    ) {
        use crate::workspace_shell::WorkspaceFolderChoice;
        self.workspace_folder_prompt_open = false;
        match choice {
            WorkspaceFolderChoice::Open(path) => self.request_project_path(path, cx),
            WorkspaceFolderChoice::Cancelled => {
                self.settings_state.onboarding.workspace_open_pending = false;
            }
            WorkspaceFolderChoice::Failed(error) => {
                if std::mem::take(&mut self.settings_state.onboarding.workspace_open_pending) {
                    self.settings_state.onboarding.error = Some(error);
                } else {
                    self.project_open_error = Some(error);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn persist_onboarding_value(
        &mut self,
        key: &'static str,
        value: Option<serde_json::Value>,
    ) {
        match value.clone() {
            Some(value) => {
                self.draft_ui_state.insert(key.into(), value);
            }
            None => {
                self.draft_ui_state.remove(key);
            }
        }
        self.api.set_ui_value(key.into(), value);
    }

    pub(super) fn hydrate_onboarding(&mut self, cx: &mut Context<Self>) {
        if self.settings_state.onboarding.hydrated {
            return;
        }
        let migration = self.settings_state.onboarding.hydrate(&self.draft_ui_state);
        if self.settings_state.onboarding.open {
            // Discover CLIs while Welcome is visible, before the Agent step.
            self.api.request_executor_install_status();
        }
        match migration {
            crate::onboarding::CompletionMigration::None => {}
            crate::onboarding::CompletionMigration::WriteCurrent => self.persist_onboarding_value(
                crate::onboarding::CURRENT_COMPLETE_KEY,
                Some(serde_json::Value::Bool(true)),
            ),
            crate::onboarding::CompletionMigration::WriteLegacy => self.persist_onboarding_value(
                crate::onboarding::LEGACY_COMPLETE_KEY,
                Some(serde_json::Value::Bool(true)),
            ),
        }
        cx.notify();
    }

    pub(super) fn complete_onboarding(&mut self, cx: &mut Context<Self>) {
        self.persist_onboarding_value(
            crate::onboarding::CURRENT_COMPLETE_KEY,
            Some(serde_json::Value::Bool(true)),
        );
        self.persist_onboarding_value(
            crate::onboarding::LEGACY_COMPLETE_KEY,
            Some(serde_json::Value::Bool(true)),
        );
        self.settings_state.onboarding.complete();
        self.resolve_startup_workspace(cx);
        cx.notify();
    }

    pub(super) fn reopen_onboarding(&mut self, reset_completion: bool, cx: &mut Context<Self>) {
        if reset_completion {
            self.persist_onboarding_value(crate::onboarding::CURRENT_COMPLETE_KEY, None);
            self.persist_onboarding_value(crate::onboarding::LEGACY_COMPLETE_KEY, None);
        }
        self.settings_state.onboarding.reopen();
        self.api.request_executor_install_status();
        self.cli_status_menu_open = false;
        self.project_switcher_open = false;
        cx.notify();
    }

    pub(super) fn enter_onboarding_agent_step(&mut self, cx: &mut Context<Self>) {
        self.set_onboarding_step(crate::onboarding::OnboardingStep::Agent, cx);
    }

    pub(super) fn onboarding_back(&mut self, cx: &mut Context<Self>) {
        if self.settings_state.onboarding.agent_save_pending
            || self.settings_state.onboarding.capability_setup_pending
            || self.settings_state.onboarding.workspace_open_pending
        {
            return;
        }
        if let Some(previous) = self.settings_state.onboarding.step.previous() {
            self.set_onboarding_step(previous, cx);
        }
    }

    /// Move to `step`, loading what that step shows.
    fn set_onboarding_step(
        &mut self,
        step: crate::onboarding::OnboardingStep,
        cx: &mut Context<Self>,
    ) {
        use crate::onboarding::OnboardingStep;
        self.settings_state.onboarding.step = step;
        self.settings_state.onboarding.error = None;
        match step {
            OnboardingStep::Welcome | OnboardingStep::Agent => {
                self.api.request_executor_install_status();
            }
            OnboardingStep::Capabilities => self.probe_onboarding_capabilities(cx),
            OnboardingStep::Theme | OnboardingStep::Workspace => {}
        }
        cx.notify();
    }

    /// Both probes are read-only: the registration status and a dry run of
    /// the skill install.
    pub(super) fn probe_onboarding_capabilities(&mut self, cx: &mut Context<Self>) {
        self.probe_cli_registration(None, cx);
        self.probe_agent_skill(false, cx);
    }

    pub(super) fn onboarding_capability_actions(&self) -> Vec<crate::onboarding::CapabilityAction> {
        crate::onboarding::capability_actions(
            self.settings_state.onboarding.capabilities,
            self.cli_registration
                .value
                .as_ref()
                .is_some_and(crate::agent_status::registers_on_continue),
            crate::agent_status::skill_state(self.agent_skill.value.as_ref()),
        )
    }

    pub(super) fn onboarding_capability_busy(&self) -> bool {
        self.cli_registration.busy || self.agent_skill.busy
    }

    pub(super) fn toggle_onboarding_capability(
        &mut self,
        capability: crate::onboarding::CapabilityAction,
        cx: &mut Context<Self>,
    ) {
        let selection = &mut self.settings_state.onboarding.capabilities;
        match capability {
            crate::onboarding::CapabilityAction::RegisterCommand => {
                selection.command = !selection.command
            }
            crate::onboarding::CapabilityAction::InstallSkill => selection.skill = !selection.skill,
        }
        cx.notify();
    }

    /// Apply what is switched on, in order, then advance. A failure keeps the
    /// step open with the control's own error so the person can retry or
    /// skip; it is never swallowed by moving on.
    fn continue_onboarding_capabilities(&mut self, cx: &mut Context<Self>) {
        use crate::onboarding::{CapabilityAction, OnboardingStep};
        if self.settings_state.onboarding.capability_setup_pending
            || self.onboarding_capability_busy()
        {
            return;
        }
        let actions = self.onboarding_capability_actions();
        if actions.is_empty() {
            self.set_onboarding_step(OnboardingStep::Theme, cx);
            return;
        }
        self.settings_state.onboarding.capability_setup_pending = true;
        self.settings_state.onboarding.error = None;
        cx.notify();
        cx.spawn(async move |shell, cx| {
            let mut completed = true;
            for action in actions {
                let succeeded = match action {
                    CapabilityAction::RegisterCommand => {
                        let Ok(job) = shell
                            .update(cx, |shell, cx| shell.cli_registration_job(Some(true), cx))
                        else {
                            return;
                        };
                        job.await.is_some_and(|status| {
                            crate::agent_status::attention(&status).primary().is_none()
                        })
                    }
                    CapabilityAction::InstallSkill => {
                        let Ok(job) = shell.update(cx, |shell, cx| shell.agent_skill_job(true, cx))
                        else {
                            return;
                        };
                        job.await == Some(crate::agent_status::SkillState::Installed)
                    }
                };
                if !succeeded {
                    completed = false;
                    break;
                }
            }
            let _ = shell.update(cx, |shell, cx| {
                let onboarding = &mut shell.settings_state.onboarding;
                // Closing or reopening the flow meanwhile clears the flag, and
                // then nothing here may move it.
                if !onboarding.capability_setup_pending {
                    return;
                }
                onboarding.capability_setup_pending = false;
                if completed && onboarding.open && onboarding.step == OnboardingStep::Capabilities {
                    shell.set_onboarding_step(OnboardingStep::Theme, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn onboarding_continue(&mut self, cx: &mut Context<Self>) {
        use crate::onboarding::OnboardingStep;
        match self.settings_state.onboarding.step {
            OnboardingStep::Welcome => self.enter_onboarding_agent_step(cx),
            OnboardingStep::Agent => {
                let Some(executor) = self.settings_state.onboarding.selected_executor else {
                    return;
                };
                if self.settings_state.onboarding.agent_save_pending {
                    return;
                }
                if self.api.request_executor_profile_update(
                    backend_protocol::UpdateExecutorProfileRequest {
                        executor: Some(executor),
                        variant: Some(None),
                        ..Default::default()
                    },
                ) {
                    self.settings_state.onboarding.agent_save_pending = true;
                    self.settings_state.onboarding.error = None;
                    cx.notify();
                } else {
                    self.settings_state.onboarding.agent_save_pending = true;
                    cx.notify();
                }
            }
            OnboardingStep::Capabilities => self.continue_onboarding_capabilities(cx),
            OnboardingStep::Theme => self.set_onboarding_step(OnboardingStep::Workspace, cx),
            OnboardingStep::Workspace => {}
        }
    }

    pub(super) fn reconcile_onboarding_agent_save(
        &mut self,
        next: &ExecutorProfileUpdateState,
        cx: &mut Context<Self>,
    ) {
        if !self.settings_state.onboarding.agent_save_pending {
            return;
        }
        match next {
            ExecutorProfileUpdateState::Saving => {}
            ExecutorProfileUpdateState::Failed(error) => {
                self.settings_state.onboarding.agent_save_pending = false;
                tracing::warn!(%error, "onboarding default agent save failed");
                self.set_onboarding_step(crate::onboarding::OnboardingStep::Capabilities, cx);
            }
            ExecutorProfileUpdateState::Idle => {
                let selected = self.settings_state.onboarding.selected_executor;
                let saved = matches!(
                    self.agents.read(cx).catalog(),
                    ExecutorCatalogState::Ready { envelope, .. }
                        if Some(envelope.profile.executor) == selected
                );
                if !saved {
                    if let Some(executor) = selected {
                        self.api.request_executor_profile_update(
                            backend_protocol::UpdateExecutorProfileRequest {
                                executor: Some(executor),
                                variant: Some(None),
                                ..Default::default()
                            },
                        );
                    }
                    return;
                }
                if let Some(selected) = selected {
                    self.persist_onboarding_value(
                        crate::onboarding::SELECTED_EXECUTOR_KEY,
                        Some(serde_json::Value::String(selected.to_string())),
                    );
                }
                self.settings_state.onboarding.agent_save_pending = false;
                let next = self
                    .settings_state
                    .onboarding
                    .step
                    .next()
                    .unwrap_or(crate::onboarding::OnboardingStep::Capabilities);
                self.set_onboarding_step(next, cx);
            }
        }
    }

    pub(super) fn choose_onboarding_workspace_folder(&mut self, cx: &mut Context<Self>) {
        if self.project_open_pending.is_some() {
            return;
        }
        self.settings_state.onboarding.workspace_open_pending = true;
        self.settings_state.onboarding.error = None;
        self.choose_workspace_folder(cx);
    }

    pub(super) fn toggle_project_switcher(
        &mut self,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_sidebar_preview();
        self.project_switcher_anchor = anchor;
        self.overview_project_switcher_open = false;
        self.project_switcher_open = !self.project_switcher_open;
        self.sidebar_customize = None;
        self.project_switcher_active_index = 0;
        self.project_open_error = None;
        self.tab_context_menu = None;
        self.sidebar_project_menu = None;
        self.session_menu = None;
        self.tooltip.clear();
        if self.project_switcher_open {
            self.dismiss_command_palette_for_overlay(cx);
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn overview_project_targets(&self, cx: &App) -> Vec<backend_protocol::ProjectId> {
        let active_project_id = self
            .workspace
            .active_project()
            .and_then(|project| project.server_project_id);
        let active_is_general = active_project_id.is_some_and(|project_id| {
            self.sessions
                .read(cx)
                .backend_projects()
                .iter()
                .any(|project| project.id == project_id && project.is_general)
        });
        let general = (!active_is_general)
            .then(|| {
                crate::open_projects::current_general(self.sessions.read(cx).backend_projects())
            })
            .flatten();
        crate::open_projects::choices(
            general,
            &self.session_ui.open_project_tabs,
            &self.overview_project_switcher_query,
        )
    }

    pub(super) fn toggle_overview_project_switcher(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_sidebar_preview();
        self.overview_project_switcher_open = !self.overview_project_switcher_open;
        self.overview_project_switcher_active_index = 0;
        self.project_switcher_open = false;
        self.sidebar_customize = None;
        self.dismiss_command_palette_for_overlay(cx);
        if self.overview_project_switcher_open {
            self.overview_project_search_input
                .update(cx, |input, cx| input.set_content("", cx));
            self.overview_project_search_input
                .read(cx)
                .focus_handle()
                .focus(window, cx);
        } else {
            self.restore_focus(window, cx);
        }
        cx.notify();
    }

    /// Closes the overview project switcher, reporting whether it was open.
    pub(super) fn dismiss_overview_project_switcher(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.overview_project_switcher_open {
            return false;
        }
        self.overview_project_switcher_open = false;
        self.restore_focus(window, cx);
        cx.notify();
        true
    }

    pub(super) fn activate_overview_project_switcher_selection(&mut self, cx: &mut Context<Self>) {
        let targets = self.overview_project_targets(cx);
        let Some(project_id) = targets
            .get(self.overview_project_switcher_active_index)
            .copied()
        else {
            return;
        };
        self.overview_project_switcher_open = false;
        self.open_project(project_id, cx);
    }

    pub(super) fn project_switcher_item_count(&self) -> usize {
        crate::project_history::read(&self.draft_ui_state).len() + 1
    }

    pub(super) fn activate_project_switcher_selection(&mut self, cx: &mut Context<Self>) {
        let recents = crate::project_history::read(&self.draft_ui_state);
        if let Some(recent) = recents.get(self.project_switcher_active_index) {
            self.request_project_path(recent.path.clone(), cx);
        } else if self.project_switcher_active_index == recents.len() {
            self.choose_workspace_folder(cx);
        }
    }

    pub(super) fn close_tab(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        if self.dictation.flow.target == Some(tab_id) {
            self.finish_dictation(false, cx);
        }
        self.remember_session_scroll(tab_id);
        let terminal_id = self.surface_tab(tab_id).and_then(|tab| match tab.kind {
            TabKind::Terminal { terminal_id, .. } => Some(terminal_id),
            _ => None,
        });
        let resource = self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .find(|tab| tab.id == tab_id)
            .and_then(|tab| match &tab.kind {
                TabKind::File { path, task_run_id } => self.file_resource(path, *task_run_id),
                _ => None,
            });
        if let Some(resource) = resource {
            self.save_file_editor_now(resource, cx);
        }
        if let Some(terminal_id) = terminal_id {
            if let Some(session) = self.terminal_sessions.get(&terminal_id) {
                session.update(cx, |session, _cx| session.discard_snapshot());
            }
        }
        if self.workspace.layout.close_tab(tab_id) {
            self.ensure_empty_pane_composers(cx);
            self.sync_cloud(cx);
            self.sync_execution_options(cx);
            self.prune_closed_tab_state(cx);
            self.api.request_ui_flush();
            self.sync_active_task_from_tab(cx);
            self.defer_restore_focus(cx);
            self.persist_workspace_ui();
            cx.notify();
        }
    }

    pub(super) fn open_tab_context_menu(
        &mut self,
        tab_id: TabId,
        owner_pane_id: PaneId,
        pinned: bool,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_project_menu = None;
        self.session_menu = None;
        let session = self.surface_tab(tab_id).and_then(|tab| match tab.kind {
            TabKind::Session { task_id, .. } => task_id,
            _ => None,
        });
        self.tab_context_menu = Some(TabContextMenu {
            tab_id,
            owner_pane_id,
            position,
            pinned,
            session,
            active_index: 0,
        });
        self.tooltip.clear();
        self.focus.focus(window, cx);
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn prune_closed_tab_state(&mut self, cx: &mut Context<Self>) {
        let live_region_tabs: HashSet<TabId> =
            self.surface_tabs().into_iter().map(|tab| tab.id).collect();
        regions::prune_region_views(&mut self.region_views.borrow_mut(), &live_region_tabs);
        self.session_header_bounds
            .borrow_mut()
            .retain(|tab, _| live_region_tabs.contains(tab));
        let mut live_tabs = self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .map(|tab| tab.id)
            .collect::<HashSet<_>>();
        live_tabs.extend(self.empty_pane_drafts.values().map(|tab| tab.id));
        live_tabs.extend(self.session_cards.surfaces.values().map(|s| s.tab.id));
        let live_tasks = self
            .surface_tabs()
            .into_iter()
            .filter_map(|tab| match tab.kind {
                TabKind::Session { task_id, .. } => task_id,
                _ => None,
            })
            .collect::<HashSet<_>>();
        let project_key = self.project_persistence_key.clone();
        self.workspace
            .navigation
            .retain(|entry| entry.project_key != project_key || live_tabs.contains(&entry.tab));
        self.sessions
            .update(cx, |sessions, cx| sessions.retain_send_tabs(&live_tabs, cx));
        self.session_ui.prompt_queues.retain(|key, _| match key {
            PromptQueueKey::Pending(tab_id) => live_tabs.contains(tab_id),
            PromptQueueKey::Task(task_id) => live_tasks.contains(task_id),
        });
        self.session_ui
            .blocked_prompt_queues
            .retain(|key| self.session_ui.prompt_queues.contains_key(key));
        self.session_ui.send_now_prompt_items.retain(|_, send_now| {
            let origin_live = send_now
                .item
                .request
                .origin_tab
                .is_some_and(|tab_id| live_tabs.contains(&TabId(tab_id)));
            let task_live = send_now
                .item
                .request
                .task_id
                .is_some_and(|task_id| live_tasks.contains(&task_id));
            origin_live || task_live
        });
        self.session_ui
            .prompt_errors
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.composers
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.conversation_views.retain_tabs(&live_tabs);
        self.composer_popovers
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.image_uploads
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.session_profile_overrides
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.execution_options
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.branch_search_inputs
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.runtime_model_queries
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.runtime_model_search_inputs
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.browser_sessions
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        let live_terminal_ids = self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .filter_map(|tab| match tab.kind {
                TabKind::Terminal { terminal_id, .. } => Some(terminal_id),
                _ => None,
            })
            .collect::<HashSet<_>>();
        self.terminal_sessions
            .retain(|terminal_id, _| live_terminal_ids.contains(terminal_id));
        self.session_ui
            .title_edit_inputs
            .retain(|task_id, _| live_tasks.contains(task_id));
        self.session_ui
            .title_focus_out_subscriptions
            .retain(|task_id, _| live_tasks.contains(task_id));
        self.session_ui
            .title_save_errors
            .retain(|task_id, _| live_tasks.contains(task_id));
        if self
            .session_ui
            .title_editing
            .is_some_and(|task_id| !live_tasks.contains(&task_id))
        {
            self.session_ui.title_editing = None;
        }
        if self
            .composer_tools_menu
            .is_some_and(|tab_id| !live_tabs.contains(&tab_id))
        {
            self.composer_tools_menu = None;
        }
        if self
            .conflict_menu
            .is_some_and(|tab_id| !live_tabs.contains(&tab_id))
        {
            self.conflict_menu = None;
        }
        self.conflict_files_expanded
            .retain(|tab_id| live_tabs.contains(tab_id));
        if self
            .runtime_menu
            .is_some_and(|menu| !live_tabs.contains(&menu.tab_id))
        {
            self.runtime_menu = None;
        }
        if self
            .execution_menu
            .is_some_and(|menu| !live_tabs.contains(&menu.tab_id))
        {
            self.execution_menu = None;
        }
        self.changed_before_draft_hydration
            .retain(|tab_id| live_tabs.contains(tab_id));
        // A document whose last tab closed goes with it once it is saved.
        self.release_unused_documents(cx);
    }

    pub(super) fn apply_tab_menu_action(&mut self, action: TabMenuAction, cx: &mut Context<Self>) {
        let Some(menu) = self.tab_context_menu.take() else {
            return;
        };
        let file_resources_before = self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .filter_map(|tab| {
                let TabKind::File { path, task_run_id } = &tab.kind else {
                    return None;
                };
                self.file_resource(path, *task_run_id)
                    .map(|resource| (tab.id, resource))
            })
            .collect::<Vec<_>>();
        let changed = match action {
            TabMenuAction::Close => {
                self.close_tab(menu.tab_id, cx);
                return;
            }
            TabMenuAction::Rename => {
                if let Some(task_id) = menu.session {
                    self.rename_session(task_id, cx);
                }
                return;
            }
            TabMenuAction::CloseOthers => self.workspace.layout.close_others(menu.tab_id),
            TabMenuAction::CloseToRight => self.workspace.layout.close_to_right(menu.tab_id),
            TabMenuAction::TogglePin => self.workspace.layout.patch_tab(
                menu.tab_id,
                TabPatch {
                    pinned: Some(!menu.pinned),
                    ..TabPatch::default()
                },
            ),
            TabMenuAction::SplitRight => {
                self.pane_maximized = false;
                self.workspace.layout.split_with_tab(
                    menu.tab_id,
                    menu.owner_pane_id,
                    DropEdge::Right,
                )
            }
            TabMenuAction::SplitDown => {
                self.pane_maximized = false;
                self.workspace.layout.split_with_tab(
                    menu.tab_id,
                    menu.owner_pane_id,
                    DropEdge::Bottom,
                )
            }
        };
        if changed {
            let live_tabs = self
                .workspace
                .layout
                .tabs()
                .into_iter()
                .map(|tab| tab.id)
                .collect::<HashSet<_>>();
            let closing_resources = file_resources_before
                .into_iter()
                .filter(|(tab_id, _)| !live_tabs.contains(tab_id))
                .map(|(_, resource)| resource)
                .collect::<HashSet<_>>();
            for resource in closing_resources {
                self.save_file_editor_now(resource, cx);
            }
            self.prune_closed_tab_state(cx);
            self.sync_active_task_from_tab(cx);
            self.persist_workspace_ui();
        }
        cx.notify();
    }

    /// Both keys and native-menu clicks use the tab chip's activation/focus path.
    pub fn select_tab_from_shortcut(
        &mut self,
        selection: crate::tab_shortcuts::TabSelection,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.modal_surface_covers_panes() || self.settings_state.onboarding.open {
            return false;
        }
        self.select_tab_in_focused_pane(selection, cx);
        true
    }

    pub(super) fn select_tab_in_focused_pane(
        &mut self,
        selection: crate::tab_shortcuts::TabSelection,
        cx: &mut Context<Self>,
    ) {
        let pane_id = self.workspace.layout.focused_pane_id;
        let Some(leaf) = self.workspace.layout.root.find_leaf_for_render(pane_id) else {
            return;
        };
        let bar = leaf.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>();
        if let Some(tab_id) = crate::tab_shortcuts::select_tab(&bar, leaf.active_tab_id, selection)
        {
            self.activate_tab(pane_id, tab_id, cx);
        }
        // An absent numbered position is still a reserved chord: no text/PTY input.
    }

    pub(super) fn handle_tab_shortcut(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let modifiers = event.keystroke.modifiers;
        let Some(selection) = crate::tab_shortcuts::match_shortcut(
            &event.keystroke.key.to_ascii_lowercase(),
            crate::tab_shortcuts::TabModifiers {
                control: modifiers.control,
                command: modifiers.platform,
                alt: modifiers.alt,
                shift: modifiers.shift,
            },
            self.platform() == ui_core::host::Platform::Mac,
        ) else {
            return false;
        };
        if !self.select_tab_from_shortcut(selection, cx) {
            return false;
        }
        window.prevent_default();
        cx.stop_propagation();
        true
    }

    pub(super) fn activate_tab(&mut self, pane_id: PaneId, tab_id: TabId, cx: &mut Context<Self>) {
        if self.workspace.layout.activate_tab(pane_id, tab_id) {
            self.conversation_views.context_menu = None;
            self.sync_active_task_from_tab(cx);
            self.defer_restore_focus(cx);
            // Render consumes this after native content is visible, including
            // the closing animation of a palette command that selected a tab.
            self.pending_tab_focus = Some(tab_id);
            if self
                .surface_tab(tab_id)
                .is_some_and(|tab| matches!(tab.kind, TabKind::Skills))
            {
                self.ensure_skills_panel_loaded(false, cx);
            }
            if self
                .surface_tab(tab_id)
                .is_some_and(|tab| matches!(tab.kind, TabKind::Settings))
            {
                self.ensure_active_settings_section_loaded(true, cx);
            }
            if let Some(scope) = self.surface_tab(tab_id).and_then(|tab| match &tab.kind {
                TabKind::Gallery { task_run_id } => self.gallery_scope(*task_run_id),
                _ => None,
            }) {
                self.ensure_gallery_loaded(scope, false);
            }
            if self.workspace.chrome.right_dock.active_panel == Some(RightDockPanel::FileTree) {
                self.ensure_active_workspace_tree(false, cx);
            }
            self.persist_workspace_ui();
            cx.notify();
        }
    }

    pub(super) fn drop_tab(
        &mut self,
        tab_id: TabId,
        target_pane: PaneId,
        target_index: Option<usize>,
        edge: DropEdge,
        cx: &mut Context<Self>,
    ) {
        let changed = if edge == DropEdge::Center {
            self.workspace
                .layout
                .move_tab(tab_id, target_pane, target_index)
        } else {
            self.workspace
                .layout
                .split_with_tab(tab_id, target_pane, edge)
        };
        if changed {
            if edge != DropEdge::Center {
                self.pane_maximized = false;
            }
            self.sync_active_task_from_tab(cx);
            self.persist_workspace_ui();
            cx.notify();
        }
    }

    /// Tells the services what this window reads, so they follow nothing
    /// else: the sessions it shows (every session tab, open or in the
    /// background, and the open session card) and the active project's
    /// drafts.
    pub(super) fn sync_followed_feeds(&self) {
        let tabs = self.workspace.layout.tabs();
        let tab_sessions = tabs.iter().filter_map(|tab| match tab.kind {
            TabKind::Session {
                task_id: Some(task_id),
                ..
            } => Some(task_id),
            _ => None,
        });
        let card_session = self
            .session_cards
            .surfaces
            .values()
            .find(|surface| Some(surface.tab.id) == self.session_cards.active_card)
            .and_then(|surface| match surface.target {
                SessionCardTarget::Session(task_id) => Some(task_id),
                SessionCardTarget::NewSession(_) => None,
            });
        self.api
            .sync_shown_tasks(tab_sessions.chain(card_session).collect());
        self.api.sync_task_draft_projects(
            self.workspace
                .active_project()
                .and_then(|project| project.server_project_id)
                .into_iter()
                .collect(),
        );
    }

    pub(super) fn sync_active_task_from_tab(&mut self, cx: &App) {
        let active_tab_id = self.active_surface_tab().map(|tab| tab.id);
        self.session_ui.active_task = match self.active_surface_tab().map(|tab| &tab.kind) {
            Some(TabKind::Session {
                task_id: Some(task_id),
                ..
            }) => Some(*task_id),
            _ => None,
        };
        self.conversation_views
            .deactivate_find_except(active_tab_id);
        if let Some(task_id) = self.session_ui.active_task {
            self.api.select_task(task_id);
        }
        self.sync_directory_ui(cx);
        self.mark_active_terminal_viewed(cx);
    }

    pub(super) fn mark_active_terminal_viewed(&mut self, cx: &App) {
        if self.is_edge()
            && (self.edge.hidden
                || !matches!(
                    self.edge.panel,
                    crate::edge::model::Panel::Session(_) | crate::edge::model::Panel::Unread
                ))
        {
            return;
        }
        if !self.drafts_hydrated {
            return;
        }
        let Some(task) = self
            .session_ui
            .active_task
            .and_then(|task_id| self.sessions.read(cx).backend_task(task_id))
        else {
            return;
        };
        if !matches!(
            self.session_activity(task, cx),
            SessionActivity::Idle(SessionOutcome::Completed | SessionOutcome::Failed)
        ) {
            return;
        }
        let task_id = task.id.to_string();
        if crate::session_read_state::has_viewed_since(
            crate::session_read_state::last_viewed_at(&self.draft_ui_state, &task_id),
            task.updated_at,
        ) {
            return;
        }
        let now = self
            .utc_now()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let Some(viewed) =
            crate::session_read_state::mark_viewed(&self.draft_ui_state, &task_id, &now)
        else {
            return;
        };
        let value = serde_json::to_value(viewed).expect("session read map is serializable");
        self.draft_ui_state
            .insert(crate::session_read_state::STORAGE_KEY.into(), value.clone());
        self.api
            .set_ui_value(crate::session_read_state::STORAGE_KEY.into(), Some(value));
    }

    pub(super) fn begin_dock_visibility_transition(
        &mut self,
        side: DockSide,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) {
        self.dock_transition_generation = self.dock_transition_generation.wrapping_add(1);
        let generation = self.dock_transition_generation;
        let transition = DockVisibilityTransition {
            collapsed,
            generation,
        };
        match side {
            DockSide::Left => self.left_dock_transition = Some(transition),
            DockSide::Right => self.right_dock_transition = Some(transition),
        }
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(DOCK_VISIBILITY_MS))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                let current = match side {
                    DockSide::Left => &mut shell.left_dock_transition,
                    DockSide::Right => &mut shell.right_dock_transition,
                };
                if current.is_some_and(|transition| transition.generation == generation) {
                    *current = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn toggle_left_dock(&mut self, cx: &mut Context<Self>) {
        if self.pane_maximized {
            self.pane_maximized = false;
            self.workspace.chrome.left_dock.set_collapsed(false);
        } else {
            self.workspace.chrome.left_dock.toggle_collapsed();
        }
        self.sync_directory_ui(cx);
        self.begin_dock_visibility_transition(
            DockSide::Left,
            self.workspace.chrome.left_dock.collapsed,
            cx,
        );
        self.persist_workspace_ui();
        cx.notify();
    }

    pub(super) fn toggle_right_dock(&mut self, cx: &mut Context<Self>) {
        let was_maximized = std::mem::take(&mut self.pane_maximized);
        let was_visible = !self.workspace.chrome.right_dock.collapsed
            && self.workspace.chrome.right_dock.active_panel.is_some();
        let dock = &mut self.workspace.chrome.right_dock;
        if was_maximized {
            dock.set_active_panel(Some(dock.active_panel.unwrap_or(RightDockPanel::FileTree)));
            dock.collapsed = false;
        } else if dock.active_panel.is_none() {
            dock.set_active_panel(Some(RightDockPanel::FileTree));
        } else {
            dock.toggle_collapsed();
        }
        if dock.active_panel == Some(RightDockPanel::FileTree) && !dock.collapsed {
            self.ensure_active_workspace_tree(false, cx);
            if let Some(backend_protocol::WorkspaceScope::Project(project_id)) =
                self.active_workspace_scope(cx)
            {
                self.api.request_review_refresh(
                    backend_protocol::GitScope::Project(project_id),
                    crate::review_state::RefreshTrigger::Background,
                );
            }
        }
        let is_visible = !self.workspace.chrome.right_dock.collapsed
            && self.workspace.chrome.right_dock.active_panel.is_some();
        if was_visible != is_visible {
            self.begin_dock_visibility_transition(DockSide::Right, !is_visible, cx);
        }
        self.persist_workspace_ui();
        cx.notify();
    }

    pub(super) fn select_right_panel(
        &mut self,
        panel: RightDockPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pane_maximized = false;
        self.capture_panel_open = false;
        self.right_panel_focused_index = panel as usize;
        if panel == RightDockPanel::Search {
            self.workspace.chrome.right_dock.focus_search();
            self.file_search_input
                .read(cx)
                .focus_handle()
                .focus(window, cx);
        } else {
            self.workspace
                .chrome
                .right_dock
                .set_active_panel(Some(panel));
        }
        if panel == RightDockPanel::SourceControl {
            self.request_active_review_refresh(cx);
        } else if panel == RightDockPanel::FileTree {
            self.ensure_active_workspace_tree(false, cx);
            if let Some(backend_protocol::WorkspaceScope::Project(project_id)) =
                self.active_workspace_scope(cx)
            {
                self.api.request_review_refresh(
                    backend_protocol::GitScope::Project(project_id),
                    crate::review_state::RefreshTrigger::Background,
                );
            }
            self.file_tree_focus.focus(window, cx);
        }
        self.persist_workspace_ui();
        cx.notify();
    }

    pub(super) fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.cli_status_menu_open = false;
        self.title_bar_more_open = false;
        self.feedback_popover_open = false;
        self.dismiss_command_palette_for_overlay(cx);
        self.settings_state.settings_menu_open = None;
        self.settings_state.settings_menu_escape_guard = None;
        self.settings_state.settings_modal_open = true;
        self.ensure_active_settings_section_loaded(true, cx);
        cx.notify();
        let focus = self.settings_state.settings_focus.clone();
        let window_handle = self.window_handle;
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_view, window, cx| focus.focus(window, cx));
        });
    }

    pub(super) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_state.settings_menu_open = None;
        self.settings_state.settings_menu_escape_guard = None;
        self.settings_state.settings_modal_open = false;
        self.settings_state.plugins.dismiss();
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub(super) fn toggle_settings_language_menu(&mut self, cx: &mut Context<Self>) {
        self.toggle_settings_menu(crate::settings_view::SettingsMenu::Language, cx);
    }

    pub(super) fn toggle_settings_menu(
        &mut self,
        menu: crate::settings_view::SettingsMenu,
        cx: &mut Context<Self>,
    ) {
        self.settings_state.settings_menu_escape_guard = None;
        let next = (self.settings_state.settings_menu_open != Some(menu)).then_some(menu);
        if next == Some(crate::settings_view::SettingsMenu::DefaultModel) {
            self.api.request_agent_models_refresh();
        }
        self.settings_state.settings_menu_open = next;
        cx.notify();
    }

    pub(super) fn dismiss_settings_menu(&mut self, cx: &mut Context<Self>) {
        if self.settings_state.settings_menu_open.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn ensure_active_settings_section_loaded(
        &mut self,
        refresh_agents: bool,
        cx: &mut Context<Self>,
    ) {
        use crate::settings_view::SettingsSection;

        match self.settings_state.settings_section {
            SettingsSection::Workspace => self.ensure_merge_settings_loaded(false, cx),
            SettingsSection::Mobile => self.ensure_mobile_loaded(cx),
            SettingsSection::Mcp => self.ensure_mcp_loaded(false, cx),
            SettingsSection::Agents => {
                self.ensure_launch_settings_loaded(refresh_agents);
                self.ensure_pi_credentials_loaded(false, cx);
                // UI feeds also pass here; only entry events refresh an existing response.
                if refresh_agents || self.agents.read(cx).cli_status().needs_initial_load() {
                    self.api.request_cli_status();
                }
                if refresh_agents {
                    self.probe_cli_registration(None, cx);
                    self.api.request_agent_models_refresh();
                }
            }
            SettingsSection::Plugins => self.load_plugins(refresh_agents, cx),
            SettingsSection::CloudLocations => {
                // Entering the section probes every host again.
                if refresh_agents {
                    self.cloud.menu = None;
                    self.cloud.vm.confirm = None;
                    self.refresh_cloud_vm(cx);
                    self.ensure_remote_hosts_loaded();
                    self.refresh_resident_backend(cx);
                }
            }
            SettingsSection::Developer => {
                if refresh_agents && self.polish_state.limit_saving.is_none() {
                    self.polish_state.limit = None;
                    self.polish_state.limit_error = None;
                }
                self.ensure_feature_flags_loaded(false, cx);
                self.ensure_worktree_diagnostics_loaded(false, cx);
                self.ensure_archived_limit(cx);
                if refresh_agents {
                    self.refresh_resident_backend(cx);
                }
            }
            SettingsSection::General => {
                if refresh_agents {
                    self.refresh_resident_backend(cx);
                }
            }
            SettingsSection::Appearance
            | SettingsSection::Editor
            | SettingsSection::Connections
            | SettingsSection::Notifications => {}
        }
    }

    pub(super) fn set_settings_section(
        &mut self,
        section: crate::settings_view::SettingsSection,
        cx: &mut Context<Self>,
    ) {
        self.settings_state.settings_menu_open = None;
        self.settings_state.plugins.dismiss();
        self.settings_state.settings_section = section;
        self.ensure_active_settings_section_loaded(true, cx);
        cx.notify();
    }

    pub(super) fn open_skills(&mut self, cx: &mut Context<Self>) {
        self.workspace
            .layout
            .open_tab(TabKind::Skills, OpenTabOptions::default());
        self.ensure_skills_panel_loaded(false, cx);
        self.persist_workspace_ui();
        cx.notify();
    }

    pub(super) fn open_gallery(&mut self, cx: &mut Context<Self>) {
        self.workspace.layout.open_tab(
            TabKind::Gallery { task_run_id: None },
            OpenTabOptions::default(),
        );
        if let Some(scope) = self.gallery_scope(None) {
            self.ensure_gallery_loaded(scope, false);
        }
        self.persist_workspace_ui();
        cx.notify();
    }

    pub(super) fn toggle_cli_status_menu(&mut self, cx: &mut Context<Self>) {
        self.cli_status_menu_open = !self.cli_status_menu_open;
        self.title_bar_more_open = false;
        self.feedback_popover_open = false;
        self.release_notes_open = false;
        if self.cli_status_menu_open {
            self.probe_agent_skill(false, cx);
            if self.agents.read(cx).cli_status().needs_initial_load() {
                self.api.request_cli_status();
            }
        }
        cx.notify();
    }

    pub(super) fn agent_status_badge(&self, cx: &App) -> bool {
        crate::agent_status::badge(
            self.agents
                .read(cx)
                .cli_status()
                .status()
                .is_some_and(|status| status.update_available),
            self.cli_registration.value.as_ref(),
            self.agent_skill.value.as_ref(),
        )
    }

    pub(super) fn probe_cli_registration(&mut self, action: Option<bool>, cx: &mut Context<Self>) {
        self.cli_registration_job(action, cx).detach();
    }

    /// Probe (`None`), install (`Some(true)`), or remove (`Some(false)`) the
    /// shell command. Resolves with the resulting status, or `None` when the
    /// job failed or one of the same kind was already running, so a caller
    /// sequencing on it can decide without waiting for a re-render.
    fn cli_registration_job(
        &mut self,
        action: Option<bool>,
        cx: &mut Context<Self>,
    ) -> Task<Option<crate::cli_registration::CliInstallStatus>> {
        use ui_core::host::Lifecycle;
        let Some(outcome) = self.cli_registration.begin(action.is_some()) else {
            return Task::ready(None);
        };
        let request = self.host.lifecycle(match action {
            None => Lifecycle::ProbeCli,
            Some(true) => Lifecycle::RegisterCli,
            Some(false) => Lifecycle::UnregisterCli,
        });
        cx.notify();
        cx.spawn(async move |shell, cx| {
            if let Err(error) = request.await {
                let _ = shell.update(cx, |shell, cx| {
                    shell
                        .cli_registration
                        .complete(Err(error.to_string()), action.is_some());
                    cx.notify();
                });
            }
            outcome.await.ok().flatten()
        })
    }

    /// The host's answer to a registration job.
    fn apply_cli_status(
        &mut self,
        status: crate::cli_registration::CliStatusResult,
        cx: &mut Context<Self>,
    ) {
        self.cli_registration
            .complete(status.result, status.action.is_some());
        cx.notify();
    }

    pub(super) fn probe_agent_skill(&mut self, install: bool, cx: &mut Context<Self>) {
        self.agent_skill_job(install, cx).detach();
    }

    /// Dry-run (`install == false`) or install the agent skill; the host
    /// answers an install with the dry run that follows it. Resolves with the
    /// resulting state, or `None` when the job failed or one of the same kind
    /// was already running.
    fn agent_skill_job(
        &mut self,
        install: bool,
        cx: &mut Context<Self>,
    ) -> Task<Option<crate::agent_status::SkillState>> {
        let Some(outcome) = self.agent_skill.begin(install) else {
            return Task::ready(None);
        };
        let request = self
            .host
            .lifecycle(ui_core::host::Lifecycle::InstallSkills { dry_run: !install });
        cx.notify();
        cx.spawn(async move |shell, cx| {
            if let Err(error) = request.await {
                let _ = shell.update(cx, |shell, cx| {
                    shell.agent_skill.complete(Err(error.to_string()), install);
                    cx.notify();
                });
            }
            outcome
                .await
                .ok()
                .flatten()
                .map(|report| crate::agent_status::skill_state(Some(&report)))
        })
    }

    /// The host's answer to a skill job.
    fn apply_skill_report(
        &mut self,
        report: crate::agent_status::SkillReportResult,
        cx: &mut Context<Self>,
    ) {
        self.agent_skill.complete(report.result, report.install);
        cx.notify();
    }

    pub(super) fn copy_cli_install(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(
            crate::agent_status::INSTALL_COMMAND.into(),
        ));
        if cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref()
            != Some(crate::agent_status::INSTALL_COMMAND)
        {
            return;
        }
        self.cli_install_copied_until =
            Some(ShellHost::now(cx).saturating_add(Duration::from_millis(1500)));
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if shell
                    .cli_install_copied_until
                    .is_some_and(|until| until <= ShellHost::now(cx))
                {
                    shell.cli_install_copied_until = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn agents_settings_visible(&self) -> bool {
        self.settings_state.settings_section == crate::settings_view::SettingsSection::Agents
            && (self.settings_state.settings_modal_open
                || matches!(
                    self.active_surface_tab().map(|t| &t.kind),
                    Some(TabKind::Settings)
                ))
    }

    pub(super) fn refresh_cli_status(&mut self, cx: &mut Context<Self>) {
        self.api.request_cli_status();
        cx.notify();
    }

    pub(super) fn start_dock_resize(&mut self, side: DockSide, x: f32) {
        let start_width = match side {
            DockSide::Left => self.workspace.chrome.left_dock.width,
            DockSide::Right => self.workspace.chrome.right_dock.width,
        };
        self.resize_drag = Some(ResizeDrag::Dock {
            side,
            start_x: x,
            start_width,
        });
    }

    pub(super) fn start_split_resize(
        &mut self,
        split: &PaneSplit,
        event: &MouseDownEvent,
        window: &Window,
    ) {
        let viewport = window.viewport_size();
        let mut center_width = f32::from(viewport.width) - PANE_GAP * 2.0;
        let mut visible_children = 1usize;
        if !self.workspace.chrome.left_dock.collapsed {
            center_width -= self.workspace.chrome.left_dock.width;
            visible_children += 1;
        }
        if !self.workspace.chrome.right_dock.collapsed
            && self.workspace.chrome.right_dock.active_panel.is_some()
        {
            center_width -= self.workspace.chrome.right_dock.width;
            visible_children += 1;
        }
        center_width -= PANE_GAP * visible_children.saturating_sub(1) as f32;
        let center_height = f32::from(viewport.height) - TOP_BAR_HEIGHT - PANE_GAP;
        let container_extent = self
            .workspace
            .layout
            .split_container_extent(split.id, center_width.max(1.0), center_height.max(1.0))
            .unwrap_or(match split.direction {
                SplitDirection::Horizontal => center_width,
                SplitDirection::Vertical => center_height,
            })
            .max(1.0);
        let start_coordinate = match split.direction {
            SplitDirection::Horizontal => f32::from(event.position.x),
            SplitDirection::Vertical => f32::from(event.position.y),
        };
        self.resize_drag = Some(ResizeDrag::Split {
            split_id: split.id,
            direction: split.direction,
            start_coordinate,
            start_sizes: split.sizes,
            container_extent,
        });
    }

    pub(super) fn update_resize(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.resize_drag.clone() else {
            return;
        };
        match drag {
            ResizeDrag::Dock {
                side,
                start_x,
                start_width,
            } => {
                let delta = f32::from(event.position.x) - start_x;
                match side {
                    DockSide::Left => self
                        .workspace
                        .chrome
                        .left_dock
                        .set_width(start_width + delta),
                    DockSide::Right => self
                        .workspace
                        .chrome
                        .right_dock
                        .set_width(start_width - delta),
                }
            }
            ResizeDrag::Split {
                split_id,
                direction,
                start_coordinate,
                start_sizes,
                container_extent,
            } => {
                let coordinate = match direction {
                    SplitDirection::Horizontal => f32::from(event.position.x),
                    SplitDirection::Vertical => f32::from(event.position.y),
                };
                let delta_percent = (coordinate - start_coordinate) / container_extent * 100.0;
                self.workspace.layout.resize_split(
                    split_id,
                    [
                        start_sizes[0] + delta_percent,
                        start_sizes[1] - delta_percent,
                    ],
                );
            }
            ResizeDrag::CbaseColumn {
                resource,
                property_id,
                start_x,
                start_width,
            } => {
                let next = (start_width + f64::from(f32::from(event.position.x) - start_x))
                    .max(knowledge_view::MIN_COLUMN_WIDTH);
                self.set_cbase_column_width(&resource, &property_id, next);
            }
        }
        cx.notify();
    }

    pub(super) fn update_pointer(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        self.pointer_position = event.position;
        if !self.tooltip_anchor.contains(&event.position) {
            // The pointer has left the trigger it last pressed, so that
            // trigger may show its tooltip again.
            self.tooltip.pointer_left_trigger();
        }
        if self.tooltip.pointer_moved() {
            self.notify_region(regions::Region::Tooltip, cx);
        }
        self.update_resize(event, cx);
        if event.pressed_button == Some(MouseButton::Left) {
            self.extend_text_selection(event.position, cx);
        } else {
            self.finish_text_selection(cx);
        }
    }

    /// Records that the element owning `text` is under the pointer, and shows
    /// its tooltip once the delay elapses. Called on every pointer move over
    /// the element: the repeated calls are what keep the tooltip alive.
    pub(super) fn tooltip_hovered(
        &mut self,
        text: SharedString,
        delay_ms: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(generation) = self.tooltip.hovered(text.as_ref()) else {
            return;
        };
        self.notify_region(regions::Region::Tooltip, cx);
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(delay_ms))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.tooltip.reveal(generation) {
                    shell.notify_region(regions::Region::Tooltip, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn request_sidebar_preview(&self, task_id: TaskId, cx: &App) {
        if self
            .pending_task_route(task_id, cx)
            .is_some_and(|(_, unresolved_temporary)| unresolved_temporary)
        {
            return;
        }
        let Some(task) = self.sessions.read(cx).display_task(task_id) else {
            return;
        };
        let key = TaskPreviewKey {
            task_id,
            updated_at: task.updated_at.to_rfc3339(),
            awaiting_input: task.awaiting_input,
        };
        if self
            .sessions
            .read(cx)
            .task_previews()
            .get(&task_id)
            .is_some_and(|preview| {
                preview.updated_at == key.updated_at && preview.awaiting_input == key.awaiting_input
            })
        {
            return;
        }
        self.api.request_task_preview(key);
    }

    pub(super) fn sidebar_row_hover(
        &mut self,
        task_id: TaskId,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        if hovered && self.sidebar_relation_hovered_session != Some(task_id) {
            self.sidebar_relation_hovered_session = Some(task_id);
            self.notify_region(regions::Region::Sidebar, cx);
        }
        let next = if hovered {
            Some(task_id)
        } else if self.sidebar_hovered_session == Some(task_id) {
            None
        } else {
            self.sidebar_hovered_session
        };
        if self.sidebar_hovered_session != next {
            self.sidebar_hovered_session = next;
            self.notify_region(regions::Region::Sidebar, cx);
        }
        self.sidebar_preview_row_hover(task_id, hovered, cx);
    }

    pub(super) fn sidebar_preview_row_hover(
        &mut self,
        task_id: TaskId,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let anchor = SessionPreviewAnchor::Row {
            top: f32::from(self.pointer_position.y) - 18.0,
        };
        self.session_preview_hover(task_id, anchor, hovered, cx);
    }

    pub(in crate::shell) fn mention_preview_leave(
        &mut self,
        task_id: TaskId,
        cx: &mut Context<Self>,
    ) {
        self.session_preview_hover(task_id, self.sidebar_preview_anchor, false, cx);
    }

    /// Hover over any session anchor, a list row or a mention in a message.
    /// One panel serves them all: it opens after a delay, and moves straight to
    /// the next anchor while it is open.
    pub(in crate::shell) fn session_preview_hover(
        &mut self,
        task_id: TaskId,
        anchor: SessionPreviewAnchor,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_preview_generation = self.sidebar_preview_generation.wrapping_add(1);
        let generation = self.sidebar_preview_generation;
        if hovered {
            self.request_sidebar_preview(task_id, cx);
            if self.sidebar_preview_target != Some(task_id) {
                self.sidebar_preview_selected_session = None;
                self.sidebar_preview_turn_generation =
                    self.sidebar_preview_turn_generation.wrapping_add(1);
            }
            self.sidebar_preview_target = Some(task_id);
            self.sidebar_preview_anchor = anchor;
            if self.sidebar_preview_visible.is_some() {
                self.sidebar_preview_visible = Some(task_id);
                self.request_sidebar_preview(task_id, cx);
                cx.notify();
                return;
            }
            cx.spawn(async move |shell, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(320))
                    .await;
                let _ = shell.update(cx, |shell, cx| {
                    if shell.sidebar_preview_generation == generation
                        && shell.sidebar_preview_target == Some(task_id)
                    {
                        shell.sidebar_preview_visible = Some(task_id);
                        shell.request_sidebar_preview(task_id, cx);
                        cx.notify();
                    }
                });
            })
            .detach();
            return;
        }

        if self.sidebar_preview_target == Some(task_id) {
            self.sidebar_preview_target = None;
        }
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(220))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.sidebar_preview_generation == generation
                    && shell.sidebar_preview_target.is_none()
                {
                    shell.sidebar_preview_visible = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn sidebar_preview_panel_hover(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.sidebar_preview_generation = self.sidebar_preview_generation.wrapping_add(1);
        let generation = self.sidebar_preview_generation;
        if hovered {
            self.sidebar_preview_target = self.sidebar_preview_visible;
            return;
        }
        self.sidebar_preview_target = None;
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(220))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.sidebar_preview_generation == generation
                    && shell.sidebar_preview_target.is_none()
                {
                    shell.sidebar_preview_visible = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn sidebar_preview_turn_hover(
        &mut self,
        task_id: TaskId,
        session_id: Uuid,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_preview_turn_generation = self.sidebar_preview_turn_generation.wrapping_add(1);
        if !hovered {
            return;
        }
        let generation = self.sidebar_preview_turn_generation;
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(120))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.sidebar_preview_turn_generation == generation
                    && shell.sidebar_preview_visible == Some(task_id)
                {
                    shell.sidebar_preview_selected_session = Some(session_id);
                    shell.api.request_task_session_preview(task_id, session_id);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn select_sidebar_preview_turn(
        &mut self,
        task_id: TaskId,
        session_id: Uuid,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_preview_turn_generation = self.sidebar_preview_turn_generation.wrapping_add(1);
        self.sidebar_preview_selected_session = Some(session_id);
        self.api.request_task_session_preview(task_id, session_id);
        cx.notify();
    }

    pub(super) fn dismiss_sidebar_preview(&mut self) {
        self.sidebar_preview_generation = self.sidebar_preview_generation.wrapping_add(1);
        self.sidebar_preview_target = None;
        self.sidebar_preview_visible = None;
        self.sidebar_preview_last_exchange.borrow_mut().take();
        self.sidebar_preview_selected_session = None;
        self.sidebar_preview_turn_generation = self.sidebar_preview_turn_generation.wrapping_add(1);
    }

    pub(super) fn finish_resize(&mut self, cx: &mut Context<Self>) {
        match self.resize_drag.take() {
            Some(ResizeDrag::CbaseColumn { resource, .. }) => {
                self.persist_cbase_definition(resource, cx);
            }
            Some(_) => self.persist_workspace_ui(),
            None => return,
        }
        cx.notify();
    }

    pub(super) fn focus_active_tab_content(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.active_surface_tab().cloned();
        self.keyboard_focus_target(cx).focus(window, cx);
        let Some(tab) = tab else {
            return;
        };
        match tab.kind {
            TabKind::Browser { .. } => {
                if let Some(session) = self.browser_sessions.get(&tab.id) {
                    let view = &session.native_view;
                    if view.is_visible() {
                        let _ = view.focus(&self.surface_mount, window, cx);
                    }
                }
            }
            TabKind::File { path, task_run_id } => {
                let Some(resource) = self.file_resource(&path, task_run_id) else {
                    return;
                };
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(native) = self.file_native_editors.get(&resource) {
                    native.view.read(cx).focus_handle(cx).focus(window, cx);
                    return;
                }
                if let Some(view) = self
                    .active_codemirror_view(&resource)
                    .filter(|view| view.is_visible())
                {
                    let _ = view.focus(&self.surface_mount, window, cx);
                    // First responder alone focuses WKWebView's document;
                    // CodeMirror also needs its editable DOM node focused.
                    evaluate_codemirror_command(&view, serde_json::json!({ "name": "focus" }));
                } else if let Some(session) = self.file_excalidraw_sessions.get(&resource) {
                    let view = &session.native_view;
                    if view.is_visible() {
                        let _ = view.focus(&self.surface_mount, window, cx);
                    }
                } else if let Some(view) = self.file_native_views.borrow().get(&resource) {
                    if view.is_visible() {
                        let _ = view.focus(&self.surface_mount, window, cx);
                    }
                } else if let Some(editor) = self.file_editor_sessions.get(&resource) {
                    editor.input.read(cx).focus_handle().focus(window, cx);
                }
            }
            _ => {}
        }
    }

    /// Resolve [`keyboard_owner`] against the live element tree.
    pub(super) fn header_focus_handle(&self, key: String, cx: &mut Context<Self>) -> FocusHandle {
        self.header_focus
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    pub(super) fn keyboard_focus_target(&mut self, cx: &mut Context<Self>) -> FocusHandle {
        if self.workspace.active_project().is_none()
            && !self.workspace.command_palette.open
            && !self.settings_state.settings_modal_open
        {
            // The onboarding dialog keeps keyboard focus off the landing.
            return if self.workspace_landing_in_progress() || self.settings_state.onboarding.open {
                self.focus.clone()
            } else {
                self.header_focus_handle("landing-open-folder".into(), cx)
            };
        }
        let active_tab = self
            .active_surface_tab()
            .map(|tab| (tab.id, tab.kind.clone()));
        let owner = keyboard_owner(
            self.settings_state.settings_modal_open,
            self.workspace.command_palette.open,
            active_tab.as_ref().map(|(id, kind)| (*id, kind)),
        );
        match owner {
            KeyboardOwner::Settings => self.settings_state.settings_focus.clone(),
            KeyboardOwner::CommandPalette => self.palette_input.read(cx).focus_handle(),
            KeyboardOwner::Composer(tab_id) => {
                self.ensure_composer(tab_id, cx);
                self.composers
                    .get(&tab_id)
                    .map(|composer| composer.read(cx).focus_handle())
                    .unwrap_or_else(|| self.focus.clone())
            }
            KeyboardOwner::Terminal(terminal_id) => self
                .terminal_sessions
                .get(&terminal_id)
                .map(|session| session.read(cx).focus_handle(cx))
                .unwrap_or_else(|| self.focus.clone()),
            KeyboardOwner::Workspace => self.focus.clone(),
        }
    }

    /// Hand the keyboard to [`Self::keyboard_focus_target`]. Navigation calls
    /// this after it changes what is in front, and overlays when they close.
    /// A target that already holds focus keeps it.
    pub(super) fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keyboard_focus_target(cx).focus(window, cx);
    }

    /// The window's focused element left the element tree. When that element
    /// is the keyboard owner itself, refocusing it would lose focus again on
    /// the next frame, so the workspace, which is always mounted, takes it.
    fn recover_lost_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.keyboard_focus_target(cx);
        if window.focused(cx).is_some_and(|focused| focused == target) {
            self.focus.focus(window, cx);
            return;
        }
        target.focus(window, cx);
    }

    /// Restore focus once the current draw finishes, for callers that change
    /// the layout: the new owner is only mounted in the next frame. Besides
    /// matching the typing feel of a route change, moving focus off an editor
    /// that just became hidden keeps macOS menu validation on the live element
    /// tree; otherwise Command-W can fall through to AppKit's default Close
    /// Window command instead of Chro's Close Tab action.
    pub(super) fn defer_restore_focus(&self, cx: &mut Context<Self>) {
        Self::defer_focus(
            cx.weak_entity(),
            self.window_handle,
            Self::restore_focus,
            cx,
        );
    }

    fn defer_focus(
        shell: WeakEntity<Self>,
        window_handle: AnyWindowHandle,
        move_focus: fn(&mut Self, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) {
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_view, window, app| {
                let _ = shell.update(app, |shell, cx| move_focus(shell, window, cx));
            });
        });
    }

    pub(super) fn native_text_input_focused(&self, window: &Window, cx: &App) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if self.file_native_editors.values().any(|native| {
            native.view.read(cx).focus_handle(cx).is_focused(window)
                || native
                    .changes
                    .as_ref()
                    .is_some_and(|(view, _)| view.read(cx).focus_handle(cx).is_focused(window))
        }) {
            return true;
        }
        self.composers
            .values()
            .chain(self.composer_setting_search_inputs.values())
            .any(|input| input.read(cx).focus_handle().is_focused(window))
            || self
                .feedback_input
                .read(cx)
                .focus_handle()
                .is_focused(window)
            || self
                .session_ui
                .approval_other_inputs
                .values()
                .any(|input| input.read(cx).focus_handle().is_focused(window))
            || self
                .session_ui
                .title_edit_inputs
                .values()
                .any(|input| input.read(cx).focus_handle().is_focused(window))
            || self.conversation_views.any_find_input_focused(window, cx)
            || self
                .branch_search_inputs
                .values()
                .chain(self.runtime_model_search_inputs.values())
                .any(|input| input.read(cx).focus_handle().is_focused(window))
            || self
                .palette_input
                .read(cx)
                .focus_handle()
                .is_focused(window)
            || self
                .sidebar_search
                .input
                .read(cx)
                .focus_handle()
                .is_focused(window)
            || self
                .archive_search_input
                .read(cx)
                .focus_handle()
                .is_focused(window)
            || self
                .overview_project_search_input
                .read(cx)
                .focus_handle()
                .is_focused(window)
            || self
                .file_search_input
                .read(cx)
                .focus_handle()
                .is_focused(window)
            || self
                .file_editor_finds
                .values()
                .any(|find| find.input.read(cx).focus_handle().is_focused(window))
            || self
                .pending_file_rename
                .as_ref()
                .is_some_and(|rename| rename.input.read(cx).focus_handle().is_focused(window))
    }

    pub(super) fn fluid_text_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.conversation_views.any_find_input_focused(window, cx)
            || self
                .branch_search_inputs
                .values()
                .chain(self.runtime_model_search_inputs.values())
                .any(|input| input.read(cx).focus_handle().is_focused(window))
            || self
                .palette_input
                .read(cx)
                .focus_handle()
                .is_focused(window)
            || self
                .sidebar_search
                .input
                .read(cx)
                .focus_handle()
                .is_focused(window)
            || self
                .archive_search_input
                .read(cx)
                .focus_handle()
                .is_focused(window)
            || self
                .overview_project_search_input
                .read(cx)
                .focus_handle()
                .is_focused(window)
            || self
                .file_search_input
                .read(cx)
                .focus_handle()
                .is_focused(window)
            || self
                .file_editor_finds
                .values()
                .any(|find| find.input.read(cx).focus_handle().is_focused(window))
            || self
                .file_views
                .csv_editors
                .values()
                .any(|editor| editor.cell_input.read(cx).focus_handle().is_focused(window))
            || self.knowledge_views.sessions.values().any(|session| {
                session
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.input.read(cx).focus_handle().is_focused(window))
            })
            || self
                .pending_file_rename
                .as_ref()
                .is_some_and(|rename| rename.input.read(cx).focus_handle().is_focused(window))
    }

    pub(super) fn on_system_select_all(
        &mut self,
        _: &crate::prompt_input::SelectAll,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.fluid_text_input_focused(window, cx) {
            window.dispatch_action(Box::new(fluid_ui::text_input::SelectAll), cx);
            return;
        }
        // A focused PromptInput consumes this same action before it bubbles
        // here, except an empty composer, which hands Cmd+A to the transcript.
        let empty_composer_focused = self.composers.values().any(|input| {
            let input = input.read(cx);
            input.focus_handle().is_focused(window) && input.is_empty()
        });
        if self.native_text_input_focused(window, cx) && !empty_composer_focused {
            return;
        }
        let Some(tab_id) = self.active_surface_tab().and_then(|tab| {
            (self.task_id_for_tab(tab.id).is_some()
                || self
                    .sessions
                    .read(cx)
                    .local()
                    .pending_prompts
                    .contains_key(&tab.id))
            .then_some(tab.id)
        }) else {
            if let Some(tab) = self.active_surface_tab().map(|tab| tab.id) {
                if !self
                    .conversation_views
                    .selection_registry(tab)
                    .borrow()
                    .all_text()
                    .is_empty()
                {
                    self.conversation_views
                        .set_selection(tab, Some(ConversationSelection::All));
                }
            }
            if self.document_selection.borrow_mut().select_all() {
                cx.notify();
            }
            return;
        };
        self.select_all_conversation_text(tab_id, cx);
    }

    /// The prompt-style editor that owns the keyboard, if one does.
    fn focused_prompt_input(&self, window: &Window, cx: &App) -> Option<Entity<PromptInput>> {
        self.composers
            .values()
            .chain(std::iter::once(&self.feedback_input))
            .chain(self.session_ui.approval_other_inputs.values())
            .chain(self.session_ui.title_edit_inputs.values())
            .find(|input| input.read(cx).focus_handle().is_focused(window))
            .cloned()
    }

    /// Copy the transcript selection, and report whether it took the command.
    ///
    /// Selecting transcript text does not move focus, so the composer keeps
    /// the keyboard while the selection is on screen. A prompt field passes
    /// Copy on when it has no selection of its own, which lands here. A field
    /// with a selection still wins: only one of the two is ever non-empty,
    /// because a press inside either surface clears the other.
    fn copy_conversation_selection(&self, window: &Window, cx: &mut Context<Self>) -> bool {
        let owns_copy = match self.focused_prompt_input(window, cx) {
            Some(input) => !input.read(cx).has_selection(),
            // Find bars, palettes and rename fields keep Copy for themselves.
            None => !self.native_text_input_focused(window, cx),
        };
        if !owns_copy {
            return false;
        }
        if let Some(mut text) = self.document_selection.borrow().selected_text() {
            if let Some(tab) = self
                .active_surface_tab()
                .map(|tab| tab.id)
                .filter(|tab| self.task_id_for_tab(*tab).is_none())
            {
                let body = self
                    .conversation_views
                    .selection_registry(tab)
                    .borrow()
                    .all_text();
                if !body.is_empty() {
                    text.push_str("\n\n");
                    text.push_str(&body);
                }
            }
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            return true;
        }
        let Some(tab_id) = self
            .active_surface_tab()
            .map(|tab| tab.id)
            .filter(|tab_id| self.conversation_views.has_selection(*tab_id))
        else {
            return false;
        };
        let text = self.conversation_selected_text(tab_id, cx);
        if text.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    pub(super) fn on_system_copy(
        &mut self,
        _: &crate::prompt_input::Copy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.copy_conversation_selection(window, cx) {
            return;
        }
        if self.fluid_text_input_focused(window, cx) {
            window.dispatch_action(Box::new(fluid_ui::text_input::Copy), cx);
        }
    }

    pub(super) fn on_system_cut(
        &mut self,
        _: &crate::prompt_input::Cut,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.fluid_text_input_focused(window, cx) {
            window.dispatch_action(Box::new(fluid_ui::text_input::Cut), cx);
        }
    }

    pub(super) fn on_system_paste(
        &mut self,
        _: &crate::prompt_input::Paste,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.fluid_text_input_focused(window, cx) {
            window.dispatch_action(Box::new(fluid_ui::text_input::Paste), cx);
        }
    }

    pub(super) fn on_menu_next_tab(
        &mut self,
        _: &crate::workspace_actions::NextTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_tab_from_shortcut(crate::tab_shortcuts::TabSelection::Next, cx);
        cx.stop_propagation();
    }

    pub(super) fn on_menu_previous_tab(
        &mut self,
        _: &crate::workspace_actions::PreviousTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_tab_from_shortcut(crate::tab_shortcuts::TabSelection::Previous, cx);
        cx.stop_propagation();
    }

    pub(super) fn on_menu_close_active_tab(
        &mut self,
        _: &crate::workspace_actions::CloseActiveTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_active_tab_from_native_menu(cx);
        cx.stop_propagation();
    }

    pub fn close_active_tab_from_native_menu(&mut self, cx: &mut Context<Self>) {
        if let Some(tab_id) = self.active_surface_tab().map(|tab| tab.id) {
            self.close_tab(tab_id, cx);
        }
    }

    pub(super) fn on_menu_close_window(
        &mut self,
        _: &crate::workspace_actions::CloseWindow,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.lifecycle(ui_core::host::Lifecycle::CloseWindow, cx);
        cx.stop_propagation();
    }

    /// Writes what the closing window holds; the host tears the window down
    /// after this returns.
    pub fn prepare_window_close(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.save_unsaved_file_edits(cx);
        self.api.request_ui_flush();
        self.window_closed = true;
        // The drivers write the saves and UI state queued on the way out,
        // then stop with every request they have in flight.
        if let Some(drivers) = self.backend_drivers.take() {
            let flushed = self.api.flush_writes();
            cx.spawn(async move |_, _| {
                let _ =
                    crate::services::rt::time::timeout(CLOSING_WINDOW_WRITE_TIMEOUT, flushed).await;
                drivers.abort();
            })
            .detach();
        }
    }

    /// Queue this window's unsaved edits on the way out of the app, and learn
    /// when they and its UI state have been written.
    pub fn flush_writes_for_quit(
        &mut self,
        cx: &mut Context<Self>,
    ) -> futures::channel::oneshot::Receiver<crate::services::WriteFlushResult> {
        self.save_unsaved_file_edits(cx);
        self.api.flush_writes()
    }

    pub(super) fn on_open_project_window(
        &mut self,
        action: &crate::workspace_shell::OpenProjectWindow,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_project_window(action, cx);
    }

    /// Asks the host to show a workspace: in its window, in this one when it
    /// shows nothing, or in a new one.
    pub fn request_project_window(
        &mut self,
        action: &crate::workspace_shell::OpenProjectWindow,
        cx: &mut Context<Self>,
    ) {
        let request = self.host.lifecycle(ui_core::host::Lifecycle::OpenWindow {
            workspace: action.workspace_path.clone(),
            route: action.route_path.clone().unwrap_or_default(),
            reuse_current: action.reuse_current_window.unwrap_or(true),
        });
        cx.spawn(async move |shell, cx| {
            if let Err(error) = request.await {
                let _ = shell.update(cx, |shell, cx| {
                    shell.show_toast(error.to_string(), true, cx)
                });
            }
        })
        .detach();
    }

    /// The host reused this window for `action`'s workspace.
    pub fn reuse_for_workspace(
        &mut self,
        action: &crate::workspace_shell::OpenProjectWindow,
        cx: &mut Context<Self>,
    ) {
        use crate::workspace_shell::{normalize_route_path, normalize_workspace_path_for_key};
        self.initial_route_path = Some(normalize_route_path(action.route_path.as_deref()));
        self.initial_route_project_applied = false;
        let target_key = normalize_workspace_path_for_key(&action.workspace_path);
        if let Some(project) = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .find(|project| normalize_workspace_path_for_key(&project.git_repo_path) == target_key)
            .cloned()
        {
            self.switch_to_project(project.id, project.git_repo_path, cx);
        } else {
            self.initial_workspace_path = Some(action.workspace_path.clone());
        }
        self.apply_initial_route(cx);
    }

    pub(super) fn on_menu_toggle_fullscreen(
        &mut self,
        _: &crate::workspace_actions::ToggleFullscreen,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        window.toggle_fullscreen();
        _cx.stop_propagation();
    }

    pub(super) fn on_menu_minimize_window(
        &mut self,
        _: &crate::workspace_actions::MinimizeWindow,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        window.minimize_window();
        _cx.stop_propagation();
    }

    pub(super) fn on_menu_zoom_window(
        &mut self,
        _: &crate::workspace_actions::ZoomWindow,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        window.zoom_window();
        _cx.stop_propagation();
    }

    pub(super) fn blocking_confirmation_open(&self) -> bool {
        self.pending_destructive_action.is_some()
            || self.pending_file_delete.is_some()
            || self.polish_state.removal.is_some()
            || self.automations.deleting.is_some()
            || self.remote_hosts.removing.is_some()
    }

    pub(super) fn dismiss_blocking_confirmation(&mut self, cx: &mut Context<Self>) {
        self.pending_destructive_action = None;
        self.pending_file_delete = None;
        self.polish_state.removal = None;
        self.automations.deleting = None;
        self.remote_hosts.removing = None;
        self.confirmation_focus = ConfirmationButton::Cancel;
        cx.notify();
    }

    pub(super) fn activate_blocking_confirmation(&mut self, cx: &mut Context<Self>) {
        if self.polish_state.removal.is_some() {
            self.confirm_session_removal(cx);
            return;
        }
        if let Some(automation) = self.automations.deleting.take() {
            self.confirmation_focus = ConfirmationButton::Cancel;
            self.delete_automation(automation.id, cx);
            cx.notify();
            return;
        }
        if self.confirm_remote_host_removal() {
            self.confirmation_focus = ConfirmationButton::Cancel;
            cx.notify();
            return;
        }
        let destructive = self.pending_destructive_action.take();
        let file = self.pending_file_delete.take();
        self.confirmation_focus = ConfirmationButton::Cancel;

        if let Some(pending) = destructive {
            match pending {
                PendingDestructiveAction::DiscardChanges { scope, action, .. } => {
                    self.execute_review_action(scope, action, cx);
                }
            }
        } else if let Some(pending) = file {
            for relative_path in pending.relative_paths {
                self.request_workspace_file_operation(
                    WorkspaceFileOperation::Delete {
                        project_id: pending.project_id,
                        relative_path,
                    },
                    cx,
                );
            }
        }
    }

    pub(super) fn handle_blocking_confirmation_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.blocking_confirmation_open() {
            return false;
        }
        match confirmation_key_action(key) {
            ConfirmationKeyAction::Dismiss => self.dismiss_blocking_confirmation(cx),
            ConfirmationKeyAction::Focus(button) => {
                self.confirmation_focus = button;
                cx.notify();
            }
            ConfirmationKeyAction::ToggleFocus => {
                self.confirmation_focus = match self.confirmation_focus {
                    ConfirmationButton::Cancel => ConfirmationButton::Confirm,
                    ConfirmationButton::Confirm => ConfirmationButton::Cancel,
                };
                cx.notify();
            }
            ConfirmationKeyAction::Activate => match self.confirmation_focus {
                ConfirmationButton::Cancel => self.dismiss_blocking_confirmation(cx),
                ConfirmationButton::Confirm => self.activate_blocking_confirmation(cx),
            },
            ConfirmationKeyAction::Consume => {}
        }
        window.prevent_default();
        cx.stop_propagation();
        true
    }

    pub(super) fn handle_settings_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_state.plugins.dismiss() {
            self.settings_state.settings_menu_escape_guard = Some(ShellHost::now(cx));
            cx.notify();
        } else if self.settings_state.mobile_address_dialog
            || self.settings_state.mobile_panel.pending_revoke.is_some()
            || self.settings_state.mobile_address_menu
        {
            if self.settings_state.mobile_panel.address_saving
                || self.settings_state.mobile_panel.revoking
            {
                return;
            }
            self.settings_state.mobile_address_dialog = false;
            self.settings_state.mobile_address_menu = false;
            self.settings_state.mobile_panel.pending_revoke = None;
            self.settings_state.settings_menu_escape_guard = Some(ShellHost::now(cx));
            cx.notify();
        } else if self.settings_state.settings_menu_open.is_some() {
            self.settings_state.settings_menu_escape_guard = Some(ShellHost::now(cx));
            self.dismiss_settings_menu(cx);
        } else if self.remote_hosts.dialog.is_some() || self.remote_hosts.row_menu.is_some() {
            // The remote host dialog, then a row's ⋯ menu, close before the
            // settings do.
            if self.remote_hosts.dialog.take().is_none() {
                self.remote_hosts.row_menu = None;
            }
            self.settings_state.settings_menu_escape_guard = Some(ShellHost::now(cx));
            cx.notify();
        } else if self
            .settings_state
            .settings_menu_escape_guard
            .take()
            .is_some_and(|dismissed_at| {
                ShellHost::now(cx).saturating_duration_since(dismissed_at)
                    < Duration::from_millis(250)
            })
        {
            // A single physical Escape can reach GPUI twice on macOS.
            // Consume the duplicate that follows a menu dismissal, just as
            // the original native select menu consumes that keypress.
        } else {
            self.close_settings(window, cx);
        }
    }

    /// Swallow a key that reached the workspace with nothing left to handle
    /// it. Keys that carry no character are offered to the responder chain
    /// when the window declines them, and AppKit ends that chain with the
    /// system alert sound. Keystrokes the platform still owns (menu
    /// equivalents, window cycling) keep falling through.
    fn consume_unprintable_key(
        &self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !unhandled_keystroke_is_dead_end(&event.keystroke) {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(super) fn dismiss_conversation_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.conversation_views.expanded_svg.is_some() {
            self.close_svg(window, cx);
        } else if self.conversation_views.table_modal.take().is_some()
            || self.conversation_views.expanded_mermaid.take().is_some()
        {
            cx.notify();
        } else {
            return false;
        }
        true
    }

    fn dismiss_workspace_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.resident.quit_confirm.take().is_some() {
            cx.notify();
        } else if self.resident.stop_confirm {
            self.close_resident_stop_confirm(cx);
        } else if self.issues.dialog_open() {
            self.close_account_dialog(cx);
        } else if self.issues.picker_open() {
            self.handle_issue_picker_key("escape", false, window, cx);
        } else if self.automations.dialog.is_some() {
            self.escape_automation_dialog(cx);
        } else if self.settings_state.settings_modal_open {
            self.handle_settings_escape(window, cx);
        } else if self.remote_hosts.dialog.is_some() {
            self.close_remote_host_dialog(cx);
        } else if self.remote_hosts.row_menu.take().is_some()
            || self.automations.row_menu.take().is_some()
            || self.automations.chip_menu.take().is_some()
        {
            cx.notify();
        } else {
            return self.dismiss_conversation_modal(window, cx);
        }
        true
    }

    pub(super) fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.metrics.begin_input("key");
        self.accessibility_focus_control = None;
        let key = event.keystroke.key.to_lowercase();
        let modifiers = event.keystroke.modifiers;
        if matches!(key.as_str(), "enter" | "return" | "space" | " ")
            && self
                .header_focus
                .borrow()
                .get("toast-action")
                .is_some_and(|focus| focus.is_focused(window))
        {
            if let Some(action) = self.toast.as_ref().and_then(|toast| toast.action.clone()) {
                self.activate_toast_action(action, cx);
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        if self.settings_state.onboarding.open {
            let can_continue = self.settings_state.onboarding.step
                != crate::onboarding::OnboardingStep::Agent
                || self.settings_state.onboarding.selected_executor.is_some();
            if let Some(action) = crate::onboarding::key_action(
                &key,
                modifiers.control,
                modifiers.platform,
                self.settings_state.onboarding.step,
                can_continue,
            ) {
                match action {
                    crate::onboarding::OnboardingKeyAction::Complete => {
                        self.complete_onboarding(cx)
                    }
                    crate::onboarding::OnboardingKeyAction::Continue => {
                        self.onboarding_continue(cx)
                    }
                }
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if self.handle_blocking_confirmation_key(&key, window, cx) {
            return;
        }
        if key == "escape" && self.dismiss_workspace_overlay(window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if self.issues.picker_open()
            && self.handle_issue_picker_key(&key, modifiers.secondary(cx), window, cx)
        {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if self.sidebar_search.open
            && self.sidebar_customize.is_none()
            && self
                .sidebar_search
                .input
                .read(cx)
                .focus_handle()
                .is_focused(window)
        {
            if self.handle_sidebar_search_key(&key, window, cx) {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            if !modifiers.secondary(cx) {
                return;
            }
        }
        if self.handle_file_surface_escape(&key, window, cx) {
            return;
        }
        if key == "escape"
            && (self.release_notes_open
                || self.title_bar_more_open
                || self.feedback_popover_open
                || self.overview_project_switcher_open)
        {
            self.release_notes_open = false;
            self.title_bar_more_open = false;
            self.feedback_popover_open = false;
            self.feedback_category = None;
            self.feedback_error = None;
            self.overview_project_switcher_open = false;
            self.restore_focus(window, cx);
            cx.notify();
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let active_tab_id = self.active_surface_tab().map(|tab| tab.id);
        if self.handle_file_editor_shortcut(&key, modifiers, window, cx) {
            return;
        }
        if self.handle_navigation_shortcut(&key, modifiers, window, cx) {
            return;
        }
        if self
            .file_search_input
            .read(cx)
            .focus_handle()
            .is_focused(window)
        {
            let query = self.file_search_input.read(cx).content().to_string();
            let popup_key = match (key.as_str(), modifiers.control) {
                ("up" | "arrowup", _) | ("p", true) => "up",
                ("down" | "arrowdown", _) | ("n", true) => "down",
                (key, _) => key,
            };
            if self.handle_file_search_popup_key(popup_key, &query, cx) {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        if self.handle_file_tree_key(&key, modifiers, window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if key == "escape" && self.file_search_sort_menu_open {
            self.file_search_sort_menu_open = false;
            cx.notify();
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if key == "escape" && self.pending_file_rename.take().is_some() {
            cx.notify();
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if key == "escape" && self.pending_file_move.take().is_some() {
            cx.notify();
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if key == "escape" && self.file_tree_context_menu.take().is_some() {
            cx.notify();
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if key == "escape" && self.close_conversation_context_menu(cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if self.diff_reveal.is_some()
            && matches!(
                key.as_str(),
                "up" | "down" | "pageup" | "pagedown" | "home" | "end" | "space" | " "
            )
        {
            self.diff_reveal = None;
        }
        if key == "escape" {
            if let Some(tab_id) = self.references_popover.take() {
                if let Some(composer) = self.composers.get(&tab_id) {
                    composer.read(cx).focus_handle().focus(window, cx);
                }
                cx.notify();
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        if key == "escape" && self.cli_status_menu_open {
            self.cli_status_menu_open = false;
            self.restore_focus(window, cx);
            cx.notify();
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if key == "f" && modifiers.secondary(cx) && !modifiers.shift && !modifiers.alt {
            if let Some(resource) = self.active_file_editor_resource() {
                self.open_file_editor_find(resource, window, cx);
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            if let Some(terminal_id) = self.active_surface_tab().and_then(|tab| {
                if let TabKind::Terminal { terminal_id, .. } = &tab.kind {
                    Some(*terminal_id)
                } else {
                    None
                }
            }) {
                if let Some(session) = self.terminal_sessions.get(&terminal_id) {
                    session.update(cx, |session, cx| session.open_search(window, cx));
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
            }
            if let Some(tab_id) = active_tab_id.filter(|tab_id| {
                self.task_id_for_tab(*tab_id).is_some()
                    || self
                        .sessions
                        .read(cx)
                        .local()
                        .pending_prompts
                        .contains_key(tab_id)
            }) {
                self.open_conversation_find(tab_id, window, cx);
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        if let Some(resource) = self.file_editor_finds.iter().find_map(|(resource, find)| {
            find.input
                .read(cx)
                .focus_handle()
                .is_focused(window)
                .then(|| resource.clone())
        }) {
            if key == "escape" {
                self.close_file_editor_find(resource, window, cx);
                window.prevent_default();
                cx.stop_propagation();
            } else if matches!(key.as_str(), "enter" | "return") && modifiers.shift {
                self.step_file_editor_find(resource, -1, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if let Some(tab_id) = self.conversation_views.focused_find_tab(window, cx) {
            if key == "escape" {
                self.close_conversation_find(tab_id, window, cx);
                window.prevent_default();
                cx.stop_propagation();
            } else if matches!(key.as_str(), "enter" | "return") && modifiers.shift {
                self.step_conversation_find(tab_id, -1, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
            // Text entry and plain Enter belong to the find field itself.
            return;
        }
        if let Some(task_id) =
            self.session_ui
                .title_edit_inputs
                .iter()
                .find_map(|(task_id, input)| {
                    input
                        .read(cx)
                        .focus_handle()
                        .is_focused(window)
                        .then_some(*task_id)
                })
        {
            if key == "escape" {
                self.cancel_title_edit(task_id, window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
            // All other keystrokes belong exclusively to the native title
            // field; don't let composer or global popovers consume them.
            return;
        }
        if modifiers.secondary(cx)
            && !modifiers.shift
            && !modifiers.alt
            && matches!(key.as_str(), "a" | "c")
        {
            if key == "c" && self.copy_conversation_selection(window, cx) {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            if self.native_text_input_focused(window, cx) {
                // Preserve native select/copy in every real editor field.
                return;
            }
            let select_all_tab = (key == "a")
                .then(|| {
                    active_tab_id.filter(|tab_id| {
                        self.task_id_for_tab(*tab_id).is_some()
                            || self
                                .sessions
                                .read(cx)
                                .local()
                                .pending_prompts
                                .contains_key(tab_id)
                    })
                })
                .flatten();
            if let Some(tab_id) = select_all_tab {
                let text = self.conversation_selectable_text(tab_id, cx);
                if !text.is_empty() {
                    self.conversation_views
                        .set_selection(tab_id, Some(ConversationSelection::All));
                    cx.notify();
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
            }
        }
        if self.handle_question_approval_key(event, window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if self.workspace.command_palette.open {
            let handled = match key.as_str() {
                "escape" => {
                    self.close_command_palette(window, cx);
                    true
                }
                "up" | "arrowup" => {
                    let item_count = self.palette_items(cx).len();
                    self.workspace.command_palette.move_cursor(-1, item_count);
                    self.palette_reveal_active.set(true);
                    self.schedule_palette_preview(cx);
                    cx.notify();
                    true
                }
                "down" | "arrowdown" => {
                    let item_count = self.palette_items(cx).len();
                    self.workspace.command_palette.move_cursor(1, item_count);
                    self.palette_reveal_active.set(true);
                    self.schedule_palette_preview(cx);
                    cx.notify();
                    true
                }
                _ => false,
            };
            if handled {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        if self.handle_review_target_key(&key, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if key == "escape" && self.close_file_tree_scope_menu(cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if let Some(menu) = self.execution_menu {
            let item_count = self.execution_menu_item_count(menu, cx);
            let handled = match key.as_str() {
                "escape" => {
                    self.execution_menu = None;
                    if let Some(composer) = self.composers.get(&menu.tab_id) {
                        composer.read(cx).focus_handle().focus(window, cx);
                    }
                    cx.notify();
                    true
                }
                "up" | "arrowup" if item_count > 0 => {
                    if let Some(menu) = self.execution_menu.as_mut() {
                        menu.active_index =
                            menu.active_index.checked_sub(1).unwrap_or(item_count - 1);
                    }
                    cx.notify();
                    true
                }
                "down" | "arrowdown" if item_count > 0 => {
                    if let Some(menu) = self.execution_menu.as_mut() {
                        menu.active_index = (menu.active_index + 1) % item_count;
                    }
                    cx.notify();
                    true
                }
                "enter" | "return" if item_count > 0 => {
                    self.select_active_execution_item(menu, window, cx);
                    true
                }
                _ => false,
            };
            if handled {
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if let Some(menu) = self.runtime_menu {
            let items = self.runtime_menu_items(menu, cx);
            let handled = match key.as_str() {
                "escape" => {
                    self.runtime_menu = None;
                    cx.notify();
                    true
                }
                "left" | "arrowleft" if menu.view != RuntimeMenuView::Root => {
                    self.runtime_menu = Some(RuntimeMenuState {
                        view: RuntimeMenuView::Root,
                        active_index: 0,
                        ..menu
                    });
                    cx.notify();
                    true
                }
                "up" | "arrowup" if !items.is_empty() => {
                    if let Some(menu) = self.runtime_menu.as_mut() {
                        menu.active_index = runtime_menu_step(&items, menu.active_index, -1);
                    }
                    self.runtime_menu_reveal_active.set(true);
                    cx.notify();
                    true
                }
                "down" | "arrowdown" if !items.is_empty() => {
                    if let Some(menu) = self.runtime_menu.as_mut() {
                        menu.active_index = runtime_menu_step(&items, menu.active_index, 1);
                    }
                    self.runtime_menu_reveal_active.set(true);
                    cx.notify();
                    true
                }
                "tab" if menu.view == RuntimeMenuView::Model => {
                    let delta = if modifiers.shift { -1 } else { 1 };
                    self.cycle_runtime_menu_runtime(menu.tab_id, delta, cx);
                    true
                }
                "enter" | "return" if !items.is_empty() => {
                    let index = menu.active_index.min(items.len() - 1);
                    self.activate_runtime_menu_item(menu.tab_id, items[index].clone(), window, cx);
                    true
                }
                _ => false,
            };
            if handled {
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if self.handle_active_approval_key(event, window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if (self.composer_tools_menu.is_some() || self.conflict_menu.is_some()) && key == "escape" {
            self.composer_tools_menu = None;
            self.conflict_menu = None;
            cx.notify();
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if let Some(tab_id) = self.active_surface_tab().map(|tab| tab.id) {
            if self.handle_composer_popover_key(tab_id, &key, None, window, cx) {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        if self.overview_project_switcher_open {
            let item_count = self.overview_project_targets(cx).len();
            let handled = match key.as_str() {
                "escape" => self.dismiss_overview_project_switcher(window, cx),
                "up" | "arrowup" if item_count > 0 => {
                    self.overview_project_switcher_active_index = self
                        .overview_project_switcher_active_index
                        .checked_sub(1)
                        .unwrap_or(item_count - 1);
                    cx.notify();
                    true
                }
                "down" | "arrowdown" if item_count > 0 => {
                    self.overview_project_switcher_active_index =
                        (self.overview_project_switcher_active_index + 1) % item_count;
                    cx.notify();
                    true
                }
                _ => false,
            };
            if handled {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        if let Some(list) = &self.archive_list {
            let item_count = list.rows().len();
            let handled = match key.as_str() {
                "escape" => {
                    self.close_archive_popover();
                    self.restore_focus(window, cx);
                    cx.notify();
                    true
                }
                "up" | "arrowup" if item_count > 0 => {
                    self.archive_popover_active_index = self
                        .archive_popover_active_index
                        .checked_sub(1)
                        .unwrap_or(item_count - 1);
                    self.reveal_archive_row(self.archive_popover_active_index);
                    cx.notify();
                    true
                }
                "down" | "arrowdown" if item_count > 0 => {
                    if self.archive_popover_active_index + 1 == item_count && list.has_more() {
                        // Past the last loaded row lies the next page, not the top.
                        self.load_more_archived(cx);
                        return;
                    }
                    self.archive_popover_active_index =
                        (self.archive_popover_active_index + 1) % item_count;
                    self.reveal_archive_row(self.archive_popover_active_index);
                    cx.notify();
                    true
                }
                "enter" | "return" if item_count > 0 => {
                    self.restore_selected_archived_session(cx);
                    self.restore_focus(window, cx);
                    true
                }
                _ => false,
            };
            if handled {
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if self.sidebar_customize.is_some() {
            if self.handle_sidebar_customize_key(&key, cx) {
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if self.project_switcher_open {
            let item_count = self.project_switcher_item_count();
            let handled = match key.as_str() {
                "escape" => {
                    self.project_switcher_open = false;
                    cx.notify();
                    true
                }
                "up" | "arrowup" => {
                    self.project_switcher_active_index = self
                        .project_switcher_active_index
                        .checked_sub(1)
                        .unwrap_or(item_count - 1);
                    cx.notify();
                    true
                }
                "down" | "arrowdown" => {
                    self.project_switcher_active_index =
                        (self.project_switcher_active_index + 1) % item_count;
                    cx.notify();
                    true
                }
                "enter" | "return" | "space" => {
                    self.activate_project_switcher_selection(cx);
                    true
                }
                _ => false,
            };
            if handled {
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if let Some(menu) = self.session_menu.as_mut() {
            if let Some(command) = menu.key(key.as_str()) {
                self.apply_session_menu_command(command, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if self.sidebar_project_menu.is_some() {
            // The menu also contains focusable color controls. Keep Tab available
            // alongside its arrow-key navigation for the primary menu actions.
            if let Some(direction) = focus_traversal(&event.keystroke) {
                match direction {
                    FocusTraversal::Next => window.focus_next(cx),
                    FocusTraversal::Previous => window.focus_prev(cx),
                }
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            let mut activate = None;
            let handled = {
                let menu = self
                    .sidebar_project_menu
                    .as_mut()
                    .expect("menu was checked above");
                match key.as_str() {
                    "escape" => {
                        self.sidebar_project_menu = None;
                        cx.notify();
                        true
                    }
                    "up" | "arrowup" => {
                        menu.active_index = menu
                            .active_index
                            .checked_sub(1)
                            .unwrap_or(SidebarProjectMenuAction::ALL.len() - 1);
                        cx.notify();
                        true
                    }
                    "down" | "arrowdown" => {
                        menu.active_index =
                            (menu.active_index + 1) % SidebarProjectMenuAction::ALL.len();
                        cx.notify();
                        true
                    }
                    "enter" | "return" | "space" => {
                        activate = Some(SidebarProjectMenuAction::ALL[menu.active_index]);
                        true
                    }
                    _ => false,
                }
            };
            if let Some(action) = activate {
                self.apply_sidebar_project_menu_action(action, cx);
            }
            if handled {
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if let Some(menu) = self.tab_context_menu.as_mut() {
            let actions = menu.actions();
            let handled = match key.as_str() {
                "escape" => {
                    self.tab_context_menu = None;
                    cx.notify();
                    true
                }
                "up" | "arrowup" => {
                    menu.active_index = menu
                        .active_index
                        .checked_sub(1)
                        .unwrap_or(actions.len() - 1);
                    cx.notify();
                    true
                }
                "down" | "arrowdown" => {
                    menu.active_index = (menu.active_index + 1) % actions.len();
                    cx.notify();
                    true
                }
                "enter" | "return" | "space" => {
                    let action = actions[menu.active_index];
                    self.apply_tab_menu_action(action, cx);
                    true
                }
                _ => false,
            };
            if handled {
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        let leader_blocked = self.native_text_input_focused(window, cx)
            || matches!(
                self.active_surface_tab().map(|tab| &tab.kind),
                Some(TabKind::Browser { .. } | TabKind::Terminal { .. })
            );
        if match_workspace_leader(
            &mut self.workspace_leader_deadline,
            &key,
            modifiers.secondary(cx) || modifiers.shift || modifiers.alt,
            leader_blocked,
            ShellHost::now(cx),
        ) {
            self.open_new_session_tab(cx);
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if key == "escape" {
            if let Some(tab_id) = self
                .active_surface_tab()
                .filter(|tab| {
                    matches!(tab.kind, TabKind::Diff { .. } | TabKind::ProjectDiff { .. })
                })
                .map(|tab| tab.id)
            {
                self.close_tab(tab_id, cx);
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        if self.scroll_active_conversation_for_key(&key, modifiers, window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if let Some(direction) = focus_traversal(&event.keystroke) {
            match direction {
                FocusTraversal::Next => window.focus_next(cx),
                FocusTraversal::Previous => window.focus_prev(cx),
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let Some(shortcut) = match_global_workspace_shortcut(
            &key,
            crate::workspace_shell::primary_workspace_modifier(
                modifiers.platform,
                modifiers.control,
            ),
            modifiers.shift,
            modifiers.alt,
        ) else {
            self.consume_unprintable_key(event, window, cx);
            return;
        };
        match shortcut {
            GlobalWorkspaceShortcut::NewChat => self.open_general_chat(cx),
            GlobalWorkspaceShortcut::CloseTab => {
                if let Some(tab_id) = self.active_surface_tab().map(|tab| tab.id) {
                    self.close_tab(tab_id, cx);
                }
            }
            GlobalWorkspaceShortcut::FileSearch => {
                self.select_right_panel(RightDockPanel::Search, window, cx)
            }
            GlobalWorkspaceShortcut::Palette => {
                self.open_command_palette(window, cx);
            }
            GlobalWorkspaceShortcut::Issues => {
                self.open_issue_picker_for_active_tab(window, cx);
            }
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(super) fn toggle_session_pin(&mut self, task_id: TaskId, cx: &mut Context<Self>) {
        self.dismiss_sidebar_preview();
        let at = self
            .utc_now()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let pins = crate::session_preferences::toggle_pin_shared(
            &self.draft_ui_state,
            &task_id.to_string(),
            &at,
        );
        let value = serde_json::to_value(pins).expect("pin map is serializable");
        self.draft_ui_state.insert(
            crate::session_preferences::PIN_STORAGE_KEY.into(),
            value.clone(),
        );
        self.api.set_ui_value(
            crate::session_preferences::PIN_STORAGE_KEY.into(),
            Some(value),
        );
        cx.notify();
    }

    /// Close the tabs of sessions that no longer exist, however and whenever
    /// they went: deleted from a phone or `chro`, or while the app was
    /// closed (see [`crate::session_grouping::SessionTabCheck`]).
    fn reconcile_session_tabs(
        &mut self,
        epoch: u64,
        answers: Vec<crate::services::SessionCheck>,
        cx: &mut Context<Self>,
    ) {
        if self.is_edge() {
            return;
        }
        let shown = crate::session_grouping::session_tab_ids(self.workspace.layout.tabs());
        let mut check = std::mem::take(&mut self.session_tab_check);
        let (ask, gone) = check.reconcile(epoch, answers, &shown, |id| {
            self.sessions.read(cx).display_task(id).is_some()
        });
        self.session_tab_check = check;
        if !ask.is_empty() {
            self.api.request_session_check(ask);
        }
        if gone.is_empty() {
            return;
        }
        let gone: HashSet<TaskId> = gone.into_iter().collect();
        for tab_id in crate::session_grouping::tabs_showing(self.workspace.layout.tabs(), &gone) {
            self.close_tab(tab_id, cx);
        }
    }

    /// Close session tabs whose task gets archived. Reacting to the feed covers
    /// every archive entry point (sidebar, API), and archiving dismisses a
    /// session everywhere the sidebar does; viewing an already-archived
    /// session stays possible.
    fn close_newly_archived_session_tabs(&mut self, cx: &mut Context<Self>) {
        let (observed, archived) = crate::session_grouping::observe_archive_transitions(
            &self.archive_observation,
            self.sessions.read(cx).backend_tasks(),
        );
        self.archive_observation = observed;
        if archived.is_empty() {
            return;
        }
        // The server archived a session because its work merged: say so and
        // offer the way back. Restoring it brings back the merged state; the
        // worktree is rebuilt from the branch on the next send.
        if let Some(task_id) = self
            .sessions
            .read(cx)
            .backend_tasks()
            .iter()
            .find(|task| {
                archived.contains(&task.id)
                    && task.archive_reason == Some(backend_protocol::ArchiveReason::Merged)
            })
            .map(|task| task.id)
        {
            self.show_action_toast(
                self.text(T::SessionArchivedAfterMerge).into(),
                polish::ToastAction {
                    label: self.text(T::Undo).into(),
                    task_id,
                    status: TaskStatus::Completed,
                },
                cx,
            );
        }
        let tabs = crate::session_grouping::tabs_showing(self.workspace.layout.tabs(), &archived);
        for tab_id in tabs {
            self.close_tab(tab_id, cx);
        }
    }

    pub(super) fn toggle_inbox_results(&mut self, cx: &mut Context<Self>) {
        let results = crate::session_preferences::toggle_inbox_results_shared(&self.draft_ui_state);
        let value = serde_json::Value::Bool(results);
        self.draft_ui_state.insert(
            crate::session_preferences::INBOX_RESULTS_STORAGE_KEY.into(),
            value.clone(),
        );
        self.api.set_ui_value(
            crate::session_preferences::INBOX_RESULTS_STORAGE_KEY.into(),
            Some(value),
        );
        self.sync_inbox(cx);
        cx.notify();
    }

    pub(super) fn toggle_nest_delegations(&mut self, cx: &mut Context<Self>) {
        let nest = crate::session_preferences::toggle_nest_delegations_shared(&self.draft_ui_state);
        let value = serde_json::Value::Bool(nest);
        self.draft_ui_state.insert(
            crate::session_preferences::NEST_DELEGATIONS_STORAGE_KEY.into(),
            value.clone(),
        );
        self.api.set_ui_value(
            crate::session_preferences::NEST_DELEGATIONS_STORAGE_KEY.into(),
            Some(value),
        );
        cx.notify();
    }

    pub(super) fn toggle_delegation_nesting(&mut self, task_id: TaskId, cx: &mut Context<Self>) {
        self.dismiss_sidebar_preview();
        if !self.collapsed_delegations.remove(&task_id) {
            self.collapsed_delegations.insert(task_id);
        }
        // The edge list holds its rows while open; folding is the user's own
        // change to them, so it shows at once.
        self.edge.held_list = None;
        cx.notify();
    }

    pub(super) fn archive_session(&mut self, task_id: TaskId, cx: &mut Context<Self>) {
        self.dismiss_sidebar_preview();
        if let Some((tab_id, true)) = self.pending_task_route(task_id, cx) {
            self.cancel_tab_prompt(tab_id, cx);
            return;
        }
        let Some(task) = self.sessions.read(cx).display_task(task_id) else {
            return;
        };
        if self.session_activity(&task, cx).is_busy() {
            self.polish_state.removal = Some(polish::SessionRemoval::Archive(Box::new(task)));
            self.confirmation_focus = ConfirmationButton::Cancel;
        } else {
            self.archive_session_now(task, cx);
        }
        cx.notify();
    }

    pub(super) fn chats_archive_open(&self) -> bool {
        self.archive_list
            .as_ref()
            .is_some_and(|list| list.target() == archive_list::ArchiveTarget::Chats)
    }

    pub(super) fn open_chats_archive_popover(
        &mut self,
        anchor_y: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chats_archive_open() {
            self.close_archive_popover();
            self.restore_focus(window, cx);
            cx.notify();
            return;
        }
        let projects = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .filter(|project| project.is_general)
            .map(|project| project.id)
            .collect();
        self.open_archive_popover(
            archive_list::ArchiveScope::Chats(projects),
            anchor_y,
            window,
            cx,
        );
    }

    pub(super) fn open_archive_popover(
        &mut self,
        scope: archive_list::ArchiveScope,
        anchor_y: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_sidebar_preview();
        let (list, request) = archive_list::ArchiveList::open(scope);
        self.archive_list = Some(list);
        self.archive_popover_anchor_y = anchor_y;
        self.reset_archive_selection();
        self.sidebar_customize = None;
        self.project_switcher_open = false;
        self.sidebar_project_menu = None;
        self.session_menu = None;
        self.archive_search_input
            .update(cx, |input, cx| input.set_content("", cx));
        if let Some(request) = request {
            self.fetch_archive_page(request, cx);
        }
        self.archive_search_input
            .read(cx)
            .focus_handle()
            .focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_archive_popover(&mut self) {
        self.archive_list = None;
        self.archive_popover_pressed = None;
        self.archive_popover_press_transition = None;
    }

    fn reset_archive_selection(&mut self) {
        self.archive_popover_active_index = 0;
        self.archive_popover_pressed = None;
        self.archive_popover_press_transition = None;
        self.archive_popover_scroll
            .0
            .borrow()
            .base_handle
            .set_offset(Point::default());
    }

    /// Animates the archive list the least distance that shows row `index`,
    /// as a keyboard move does. Before the list has been laid out it jumps.
    fn reveal_archive_row(&self, index: usize) {
        let item_count = self
            .archive_list
            .as_ref()
            .map_or(0, archive_list::ArchiveList::item_count);
        let (base, size) = {
            let state = self.archive_popover_scroll.0.borrow();
            (state.base_handle.clone(), state.last_item_size)
        };
        let Some(size) = size.filter(|_| item_count > 0) else {
            self.archive_popover_scroll
                .scroll_to_item(index, gpui::ScrollStrategy::Nearest);
            return;
        };
        let row = size.contents.height / item_count as f32;
        let top = row * index as f32;
        let bottom = top + row;
        let mut offset = base.offset();
        let scroll_top = -offset.y;
        if top < scroll_top {
            offset.y = -top;
        } else if bottom > scroll_top + size.item.height {
            offset.y = -(bottom - size.item.height);
        } else {
            return;
        }
        base.scroll_to_animated(offset, Duration::from_millis(250));
    }

    fn search_archive(&mut self, query: String, cx: &mut Context<Self>) {
        let Some(list) = &mut self.archive_list else {
            return;
        };
        let request = list.search(query);
        self.reset_archive_selection();
        if let Some(request) = request {
            self.fetch_archive_page(request, cx);
        }
        cx.notify();
    }

    pub(super) fn load_more_archived(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.archive_list.as_mut().and_then(|list| list.next_page()) {
            self.fetch_archive_page(request, cx);
            cx.notify();
        }
    }

    /// Ask the server for one page of the open archive list. The answer lands
    /// only if that list is still open and still on the same search.
    fn fetch_archive_page(&mut self, request: archive_list::PageRequest, cx: &mut Context<Self>) {
        let Some(backend) = self.backend() else {
            let message = self.ui_label(
                "The server is not connected.",
                "サーバーに接続していません。",
            );
            if let Some(list) = &mut self.archive_list {
                list.receive(request.generation, Err(message.into()));
            }
            return;
        };
        let archive_list::PageRequest { generation, query } = request;
        let response = async move { backend.session_list(&query).await };
        cx.spawn(async move |shell, cx| {
            let page = response.await.map_err(|e| e.to_string());
            let _ = shell.update(cx, |shell, cx| {
                if let Some(list) = &mut shell.archive_list {
                    list.receive(generation, page);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Press or release an archive row button; its icon eases between full
    /// size and 97% from wherever the previous ease left it.
    pub(super) fn set_archive_button_pressed(
        &mut self,
        button: ArchiveRowButton,
        pressed: bool,
        cx: &mut Context<Self>,
    ) {
        let now = ShellHost::now(cx);
        let from_scale = self
            .archive_popover_press_transition
            .filter(|transition| transition.button == button)
            .map(|transition| {
                archive_press_scale(
                    transition.from_scale,
                    transition.to_scale,
                    tailwind_ease_out(
                        (now.saturating_duration_since(transition.started_at)
                            .as_secs_f32()
                            / 0.15)
                            .clamp(0.0, 1.0),
                    ),
                )
            })
            .unwrap_or_else(|| {
                if self.archive_popover_pressed == Some(button) {
                    0.97
                } else {
                    1.0
                }
            });
        let to_scale = if pressed { 0.97 } else { 1.0 };
        self.archive_popover_pressed = pressed.then_some(button);
        self.archive_popover_press_generation =
            self.archive_popover_press_generation.wrapping_add(1);
        let generation = self.archive_popover_press_generation;
        self.archive_popover_press_transition = Some(ArchivePressTransition {
            button,
            from_scale,
            to_scale,
            generation,
            started_at: now,
        });
        cx.notify();
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if shell
                    .archive_popover_press_transition
                    .is_some_and(|transition| transition.generation == generation)
                {
                    shell.archive_popover_press_transition = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Restore a session from the open archive list. It leaves the list at
    /// once; the task stream brings it back to the sidebar.
    pub(super) fn restore_archived_session(&mut self, task_id: TaskId, cx: &mut Context<Self>) {
        self.api
            .request_task_status_change(task_id, TaskStatus::Pending, false);
        if let Some(list) = &mut self.archive_list {
            list.remove(task_id);
            let count = list.rows().len();
            if count == 0 && !list.has_more() {
                self.close_archive_popover();
            } else {
                self.archive_popover_active_index = self
                    .archive_popover_active_index
                    .min(count.saturating_sub(1));
                if count == 0 {
                    self.load_more_archived(cx);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn restore_selected_archived_session(&mut self, cx: &mut Context<Self>) {
        let Some(task_id) = self
            .archive_list
            .as_ref()
            .and_then(|list| list.row(self.archive_popover_active_index))
            .map(|row| row.id)
        else {
            return;
        };
        self.close_archive_popover();
        self.restore_archived_session(task_id, cx);
    }

    /// Folds a top-level band of the left dock away, or unfolds it. Persisted,
    /// so the choice survives a restart.
    pub(super) fn toggle_sidebar_section_collapsed(
        &mut self,
        section: crate::session_preferences::SidebarSection,
        cx: &mut Context<Self>,
    ) {
        let collapsed = crate::session_preferences::toggle_collapsed_section_shared(
            &self.draft_ui_state,
            section,
        );
        let value = crate::session_preferences::collapsed_sections_value(&collapsed);
        self.draft_ui_state.insert(
            crate::session_preferences::COLLAPSED_SECTIONS_STORAGE_KEY.into(),
            value.clone(),
        );
        self.api.set_ui_value(
            crate::session_preferences::COLLAPSED_SECTIONS_STORAGE_KEY.into(),
            Some(value),
        );
        cx.notify();
    }

    pub(super) fn toggle_project_collapsed(
        &mut self,
        project_id: backend_protocol::ProjectId,
        cx: &mut Context<Self>,
    ) {
        if !self.collapsed_projects.remove(&project_id) {
            self.collapsed_projects.insert(project_id);
        }
        self.sync_directory_ui(cx);
        cx.notify();
    }

    pub(super) fn open_sidebar_project_menu(
        &mut self,
        project_id: backend_protocol::ProjectId,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_sidebar_preview();
        self.sidebar_project_menu = Some(SidebarProjectMenu {
            project_id,
            position,
            active_index: 0,
        });
        self.session_menu = None;
        self.tab_context_menu = None;
        self.sidebar_customize = None;
        self.project_switcher_open = false;
        self.tooltip.clear();
        self.focus.focus(window, cx);
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn open_session_menu(
        &mut self,
        task_id: TaskId,
        anchor: SessionMenuAnchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_sidebar_preview();
        let pinned = crate::session_preferences::read_pins(&self.draft_ui_state)
            .contains_key(&task_id.to_string());
        let can_use_worktree = self
            .sessions
            .read(cx)
            .display_task(task_id)
            .and_then(|task| {
                self.sessions
                    .read(cx)
                    .backend_projects()
                    .iter()
                    .find(|project| project.id == task.project_id)
            })
            .is_some_and(|project| !project.is_general && !project.git_repo_path.is_empty());
        // One entry per application, then the copy-path entry.
        let applications = crate::open_in::options(self.platform()).len();
        let open_in_entries = if applications > 0 && self.session_folder(task_id, cx).is_some() {
            applications + 1
        } else {
            0
        };
        self.session_menu = Some(SessionMenu::new(
            task_id,
            anchor,
            pinned,
            can_use_worktree,
            open_in_entries,
        ));
        self.sidebar_project_menu = None;
        self.tab_context_menu = None;
        self.sidebar_customize = None;
        self.project_switcher_open = false;
        self.tooltip.clear();
        self.focus.focus(window, cx);
        cx.stop_propagation();
        cx.notify();
    }

    /// Opens the menu from the `⋯` of the session's header, or closes it when
    /// that `⋯` opened it.
    pub(super) fn toggle_session_header_menu(
        &mut self,
        tab_id: TabId,
        task_id: TaskId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session_menu.is_some_and(|menu| {
            menu.task_id == task_id && matches!(menu.anchor, SessionMenuAnchor::Button(_))
        }) {
            self.session_menu = None;
            cx.notify();
            return;
        }
        let Some(header) = self.session_header_bounds.borrow().get(&tab_id).copied() else {
            return;
        };
        self.open_session_menu(
            task_id,
            SessionMenuAnchor::Button(session_header_menu_button(header)),
            window,
            cx,
        );
    }

    pub(super) fn apply_session_menu_command(
        &mut self,
        command: SessionMenuCommand,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.session_menu else {
            return;
        };
        if command == SessionMenuCommand::Redraw {
            cx.notify();
            return;
        }
        self.session_menu = None;
        match command {
            SessionMenuCommand::Redraw | SessionMenuCommand::Close => {}
            SessionMenuCommand::Run(item) => self.run_session_menu_item(menu.task_id, item, cx),
            SessionMenuCommand::Choose(SessionSubmenu::Continue, index) => {
                let workspace = if index == 0 {
                    backend_protocol::ForkWorkspace::Same
                } else {
                    backend_protocol::ForkWorkspace::NewWorktree
                };
                self.api.request_task_fork(menu.task_id, Some(workspace));
            }
            SessionMenuCommand::Choose(SessionSubmenu::OpenIn, index) => {
                match crate::open_in::options(self.platform()).get(index) {
                    Some(option) => self.open_session_in(menu.task_id, option.id, cx),
                    None => self.copy_session_folder(menu.task_id, cx),
                }
            }
        }
        cx.notify();
    }

    fn run_session_menu_item(
        &mut self,
        task_id: TaskId,
        item: SessionMenuItem,
        cx: &mut Context<Self>,
    ) {
        match item {
            SessionMenuItem::Rename => self.rename_session(task_id, cx),
            SessionMenuItem::TogglePin => self.toggle_session_pin(task_id, cx),
            SessionMenuItem::Continue => self.api.request_task_fork(task_id, None),
            // Open in only opens its submenu.
            SessionMenuItem::OpenIn => {}
            SessionMenuItem::Archive => self.archive_session(task_id, cx),
            SessionMenuItem::Delete => self.request_session_delete(task_id, cx),
        }
    }

    pub(super) fn apply_sidebar_project_menu_action(
        &mut self,
        action: SidebarProjectMenuAction,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.sidebar_project_menu.take() else {
            return;
        };
        match action {
            SidebarProjectMenuAction::Reveal => {
                if let Some(path) = self
                    .sessions
                    .read(cx)
                    .backend_projects()
                    .iter()
                    .find(|project| project.id == menu.project_id)
                    .map(|project| std::path::PathBuf::from(&project.git_repo_path))
                    .filter(|path| !path.as_os_str().is_empty())
                {
                    cx.reveal_path(&path);
                }
            }
            SidebarProjectMenuAction::Remove => {
                let next = crate::open_projects::close(
                    &self.session_ui.open_project_tabs,
                    &menu.project_id.to_string(),
                );
                if next != self.session_ui.open_project_tabs {
                    self.session_ui.open_project_tabs = next;
                    self.collapsed_projects.remove(&menu.project_id);
                    let now = self.utc_now();
                    let removals = crate::open_projects::record_removal(
                        &mut self.draft_ui_state,
                        &menu.project_id.to_string(),
                        now,
                    );
                    self.api.set_ui_value(
                        crate::open_projects::REMOVALS_KEY.into(),
                        Some(removals.to_value()),
                    );
                    self.store_open_projects();
                    self.api.request_ui_flush();
                }
            }
        }
        cx.notify();
    }

    pub(super) fn set_project_badge_color(
        &mut self,
        project_id: backend_protocol::ProjectId,
        badge_color: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_project_menu = None;
        if let Some(mut project) = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .find(|project| project.id == project_id)
            .cloned()
        {
            project.badge_color = badge_color.clone();
            self.sessions
                .update(cx, |sessions, cx| sessions.upsert_project(project, cx));
        }
        self.api
            .request_project_badge_color(project_id, badge_color);
        cx.notify();
    }

    pub(super) fn toggle_all_projects_collapsed(&mut self, cx: &mut Context<Self>) {
        if crate::session_grouping::read_group_mode(&self.draft_ui_state)
            != crate::session_grouping::SessionGroupMode::Project
        {
            let keys = self
                .sidebar_session_groups(cx)
                .into_iter()
                .filter(|group| !group.name.is_empty())
                .map(|group| group.key)
                .collect::<Vec<_>>();
            let all_collapsed = !keys.is_empty()
                && keys
                    .iter()
                    .all(|key| self.collapsed_session_groups.contains(key));
            if all_collapsed {
                self.collapsed_session_groups.clear();
            } else {
                self.collapsed_session_groups.extend(keys);
            }
            cx.notify();
            return;
        }
        let project_ids = self
            .sidebar_project_groups(cx)
            .into_iter()
            .map(|group| group.id)
            .collect::<Vec<_>>();
        if project_ids.is_empty() {
            return;
        }
        let all_collapsed = project_ids
            .iter()
            .all(|id| self.collapsed_projects.contains(id));
        if all_collapsed {
            self.collapsed_projects.clear();
        } else {
            self.collapsed_projects.extend(project_ids);
        }
        cx.notify();
    }

    /// Visible sessions in the sidebar's sort order.
    pub(super) fn sidebar_visible_tasks(&self, cx: &App) -> Rc<Vec<backend_protocol::Task>> {
        let unordered = self.sidebar_visible_tasks_unordered_list(cx);
        let mode = crate::session_preferences::read_sort_mode(&self.draft_ui_state);
        self.sidebar_sorted_tasks
            .get((unordered.generation, mode), || {
                let mut tasks = unordered.tasks.as_ref().clone();
                sort_sidebar_tasks(&mut tasks, mode);
                tasks
            })
            .tasks
    }

    /// The sessions the left panel lists: the visible ones its filters keep,
    /// in its chat order. The inbox and the directory map keep reading every
    /// visible session.
    pub(super) fn sidebar_listed_tasks(&self, cx: &App) -> Rc<Vec<backend_protocol::Task>> {
        self.sidebar_ordered_tasks(&crate::sidebar_view::read_filters(&self.draft_ui_state), cx)
    }

    pub(super) fn sidebar_ordered_tasks(
        &self,
        filters: &crate::sidebar_view::SidebarFilters,
        cx: &App,
    ) -> Rc<Vec<backend_protocol::Task>> {
        let visible = self.sidebar_visible_tasks(cx);
        let order = crate::sidebar_view::read_chat_order(&self.draft_ui_state);
        if !filters.is_active() && order == crate::sidebar_view::ChatOrder::Updated {
            return visible;
        }
        let mut tasks = visible
            .iter()
            .filter(|task| {
                !filters.is_active() || filters.matches(&self.sidebar_filter_facts(task, cx))
            })
            .cloned()
            .collect::<Vec<_>>();
        crate::sidebar_view::apply_chat_order(&mut tasks, order, |task| {
            self.session_activity(task, cx)
        });
        Rc::new(tasks)
    }

    pub(super) fn sidebar_filter_facts(
        &self,
        task: &backend_protocol::Task,
        cx: &App,
    ) -> crate::sidebar_view::FilterFacts {
        crate::sidebar_view::FilterFacts {
            state: crate::session_grouping::session_state_of(self.session_activity(task, cx)),
            unread: self.sidebar_task_unread(task, cx),
            merge: task.merge_state,
            environment: crate::sidebar_view::environment_key(&self.session_environment(task.id)),
        }
    }

    /// The session-list marker of `task`: unread, failed unread, cleaned or
    /// none, from its activity and this machine's read state.
    pub(super) fn session_marker(
        &self,
        task: &backend_protocol::Task,
        cx: &App,
    ) -> TaskStatusMarker {
        crate::session_read_state::marker(
            task,
            self.session_activity(task, cx),
            crate::session_read_state::last_viewed_at(&self.draft_ui_state, &task.id.to_string()),
            self.automations.store.is_quiet(task.id),
        )
    }

    /// A finished session the user has not opened since it changed: the blue
    /// dot, or the amber warning when it failed.
    pub(super) fn sidebar_task_unread(&self, task: &backend_protocol::Task, cx: &App) -> bool {
        matches!(
            self.session_marker(task, cx),
            TaskStatusMarker::CompletedUnread | TaskStatusMarker::FailedUnread
        )
    }

    pub(super) fn sidebar_visible_tasks_unordered(
        &self,
        cx: &App,
    ) -> Rc<Vec<backend_protocol::Task>> {
        self.sidebar_visible_tasks_unordered_list(cx).tasks
    }

    fn sidebar_visible_tasks_unordered_list(&self, cx: &App) -> session::TaskList {
        let display = self.sessions.read(cx).display_tasks();
        let open_ids = self
            .session_ui
            .open_project_tabs
            .iter()
            .filter_map(|tab| tab.id.parse::<backend_protocol::ProjectId>().ok())
            .collect::<HashSet<_>>();
        let scratch_ids = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .filter(|project| project.is_general)
            .map(|project| project.id)
            .collect::<HashSet<_>>();
        let inputs = SidebarVisibleInputs {
            display: display.generation,
            deleting: self.polish_state.deleting.clone(),
            open_ids: open_ids.clone(),
            scratch_ids: scratch_ids.clone(),
        };
        self.sidebar_visible_tasks.get(inputs, || {
            display
                .tasks
                .iter()
                .filter(|task| !self.polish_state.deleting.contains(&task.id))
                .filter(|task| {
                    !matches!(task.status, TaskStatus::Cancelled)
                        && crate::session_grouping::is_inbox_session(task, &open_ids, &scratch_ids)
                })
                .cloned()
                .collect()
        })
    }

    pub(super) fn sidebar_project_groups(&self, cx: &App) -> Vec<SidebarProjectGroup> {
        self.sidebar_project_groups_for(&self.sidebar_listed_tasks(cx), cx)
    }

    pub(super) fn sidebar_project_groups_for(
        &self,
        visible: &[backend_protocol::Task],
        cx: &App,
    ) -> Vec<SidebarProjectGroup> {
        let pins = crate::session_preferences::read_pins(&self.draft_ui_state);
        let mode = crate::session_preferences::read_sort_mode(&self.draft_ui_state);
        let scratch_ids = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .filter(|project| project.is_general)
            .map(|project| project.id)
            .collect::<HashSet<_>>();
        let project_tasks = visible
            .iter()
            .filter(|task| {
                !scratch_ids.contains(&task.project_id) && !pins.contains_key(&task.id.to_string())
            })
            .cloned()
            .collect::<Vec<_>>();
        let mut ordered_projects = self
            .session_ui
            .open_project_tabs
            .iter()
            .filter_map(|tab| {
                let id = tab.id.parse::<backend_protocol::ProjectId>().ok()?;
                if scratch_ids.contains(&id) {
                    return None;
                }
                Some((id, tab.name.clone()))
            })
            .collect::<Vec<_>>();
        let mut latest = HashMap::new();
        if mode == crate::session_preferences::ProjectSortMode::Recent {
            for task in &project_tasks {
                let at = latest.entry(task.project_id).or_insert(task.updated_at);
                *at = (*at).max(task.updated_at);
            }
        }
        ordered_projects.sort_by(|(a_id, a_name), (b_id, b_name)| match mode {
            crate::session_preferences::ProjectSortMode::Recent => latest
                .get(b_id)
                .cmp(&latest.get(a_id))
                .then_with(|| crate::session_grouping::compare_project_names(a_name, b_name)),
            crate::session_preferences::ProjectSortMode::NameAsc => {
                crate::session_grouping::compare_project_names(a_name, b_name)
            }
            crate::session_preferences::ProjectSortMode::NameDesc => {
                crate::session_grouping::compare_project_names(b_name, a_name)
            }
        });
        let project_names = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .map(|project| (project.id, project.name.clone()))
            .chain(ordered_projects.iter().cloned())
            .collect::<HashMap<_, _>>();
        let labels = crate::session_grouping::GroupLabels::localized(self.locale());
        crate::session_grouping::group_sessions(crate::session_grouping::GroupSessionsInput {
            tasks: &project_tasks,
            mode: crate::session_grouping::SessionGroupMode::Project,
            project_names: &project_names,
            pinned_projects: &ordered_projects,
            now_millis: self.utc_now().timestamp_millis(),
            labels: &labels,
            environments: &HashMap::new(),
            activity: &|task| self.session_activity(task, cx),
        })
        .into_iter()
        .filter_map(|group| {
            Some(SidebarProjectGroup {
                id: group.project_id?,
                name: group.label,
                badge_color: self
                    .sessions
                    .read(cx)
                    .backend_projects()
                    .iter()
                    .find(|project| Some(project.id) == group.project_id)
                    .and_then(|project| project.badge_color.clone()),
                tasks: group.tasks,
            })
        })
        .collect()
    }

    pub(super) fn sidebar_session_groups(&self, cx: &App) -> Vec<SidebarSessionGroup> {
        self.sidebar_session_groups_for(&self.sidebar_listed_tasks(cx), cx)
    }

    pub(super) fn sidebar_session_groups_for(
        &self,
        visible: &[backend_protocol::Task],
        cx: &App,
    ) -> Vec<SidebarSessionGroup> {
        let mode = crate::session_grouping::read_group_mode(&self.draft_ui_state);
        if mode == crate::session_grouping::SessionGroupMode::Project {
            return Vec::new();
        }
        let pins = crate::session_preferences::read_pins(&self.draft_ui_state);
        let tasks = visible
            .iter()
            .filter(|task| !pins.contains_key(&task.id.to_string()))
            .cloned()
            .collect::<Vec<_>>();
        let project_names = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .map(|project| (project.id, project.name.clone()))
            .collect::<HashMap<_, _>>();
        let labels = crate::session_grouping::GroupLabels::localized(self.locale());
        crate::session_grouping::group_sessions(crate::session_grouping::GroupSessionsInput {
            tasks: &tasks,
            mode,
            project_names: &project_names,
            pinned_projects: &[],
            now_millis: self.utc_now().timestamp_millis(),
            labels: &labels,
            environments: &self.session_environments(cx),
            activity: &|task| self.session_activity(task, cx),
        })
        .into_iter()
        .map(|group| SidebarSessionGroup {
            key: group.key,
            name: group.label,
            tasks: group.tasks,
        })
        .collect()
    }

    pub(super) fn new_session_for_project(
        &mut self,
        project_id: backend_protocol::ProjectId,
        cx: &mut Context<Self>,
    ) {
        if let Some(project) = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .find(|project| project.id == project_id)
            .cloned()
        {
            self.switch_to_project(project.id, project.git_repo_path, cx);
        }
        let active = self
            .workspace
            .active_project()
            .and_then(|project| project.server_project_id);
        if active == Some(project_id) {
            self.open_new_session_tab(cx);
        }
    }

    /// Pick an agent on the onboarding agent step.
    pub(super) fn select_onboarding_agent(
        &mut self,
        executor: BaseCodingAgent,
        cx: &mut Context<Self>,
    ) {
        self.settings_state.onboarding.selected_executor = Some(executor);
        self.settings_state.onboarding.error = None;
        cx.notify();
    }

    fn task_profile_for_tab<'a>(
        &self,
        tab_id: TabId,
        cx: &'a App,
    ) -> Option<&'a ExecutorProfileId> {
        self.task_id_for_tab(tab_id).and_then(|task_id| {
            self.sessions
                .read(cx)
                .task_executor_profiles()
                .get(&task_id)
        })
    }

    /// The profile the next turn on this tab carries. A new session set to
    /// start on a remote host carries the host's agent (Hermes).
    pub(super) fn profile_for_tab<'a>(
        &'a self,
        tab_id: TabId,
        cx: &'a App,
    ) -> Option<&'a ExecutorProfileId> {
        self.fixed_profile_for_tab(tab_id, cx)
            .or_else(|| self.chosen_profile_for_tab(tab_id, cx))
    }

    /// The profile picked for this tab, ignoring a location's fixed agent.
    pub(super) fn chosen_profile_for_tab<'a>(
        &'a self,
        tab_id: TabId,
        cx: &'a App,
    ) -> Option<&'a ExecutorProfileId> {
        runtime_options::session_profile(
            self.session_profile_overrides.get(&tab_id),
            self.task_profile_for_tab(tab_id, cx),
            self.agents.read(cx).global_executor_profile(),
        )
    }

    /// The profile the next turn on this tab will carry, made editable.
    ///
    /// Reasoning and speed are picked on top of whatever the tab currently
    /// resolves to, so a session that has only ever taken its profile from its
    /// task still accepts an override without first picking a model.
    pub(super) fn profile_override_for_tab(
        &mut self,
        tab_id: TabId,
        cx: &App,
    ) -> Option<&mut ExecutorProfileId> {
        // Recheck at activation, including when a turn started with a menu open.
        if self.executor_locks(tab_id, cx).model_locked {
            return None;
        }
        let resolved = self.profile_for_tab(tab_id, cx)?.clone();
        Some(
            self.session_profile_overrides
                .entry(tab_id)
                .or_insert(resolved),
        )
    }

    pub(super) fn executor_locks(
        &self,
        tab_id: TabId,
        cx: &App,
    ) -> runtime_options::ExecutorSettingLocks {
        let task_id = self.surface_tab(tab_id).and_then(|tab| match tab.kind {
            TabKind::Session { task_id, .. } => task_id,
            _ => None,
        });
        let has_task_run = task_id.is_some_and(|id| {
            self.sessions
                .read(cx)
                .task_executor_profiles()
                .contains_key(&id)
                || self
                    .sessions
                    .read(cx)
                    .task_runs()
                    .get(&id)
                    .is_some_and(|state| !state.runs().is_empty())
        });
        let is_sending = self.tab_is_sending(tab_id, cx);
        runtime_options::resolve_locks(has_task_run, is_sending)
    }

    pub(super) fn localized_effort_value(
        &self,
        profile: &ExecutorProfileId,
        models: &[ModelOption],
    ) -> String {
        if self.locale() == Locale::En {
            return runtime_options::profile_reasoning_label(profile, models);
        }
        if let Some(effort) = &profile.reasoning_effort {
            return self.effort_label(effort).into();
        }
        runtime_options::selected_model(profile, models)
            .and_then(|model| model.default_effort.as_ref())
            .map_or_else(
                || "デフォルト".into(),
                |effort| format!("デフォルト（{}）", self.effort_label(effort)),
            )
    }

    pub(super) fn runtime_pill_labels(&self, tab_id: TabId, cx: &App) -> (String, Option<String>) {
        // An SSH host runs its own agent and model; the pill names that agent.
        if let Some(agent) = self.remote_host_agent_for_tab(tab_id, cx) {
            return (crate::remote_hosts::agent_label(agent).into(), None);
        }
        match self.agents.read(cx).catalog() {
            ExecutorCatalogState::Loading => (self.text(T::LoadingMessage).into(), None),
            ExecutorCatalogState::Failed(_) => {
                (self.ui_label("Unavailable", "利用できません").into(), None)
            }
            ExecutorCatalogState::Ready { .. } => self
                .profile_for_tab(tab_id, cx)
                .map(|profile| {
                    let models = self.agents.read(cx).runtime_models();
                    let (name, detail) = runtime_options::pill_labels(profile, &models);
                    if self.locale() == Locale::En || detail.is_none() {
                        return (name, detail);
                    }
                    let effort = profile
                        .reasoning_effort
                        .as_ref()
                        .filter(|_| {
                            !runtime_options::reasoning_options(profile, &models).is_empty()
                        })
                        .map(|value| self.effort_label(value));
                    let fast = (profile.speed == Some(SpeedMode::Fast)
                        && !runtime_options::speed_options(profile, &models).is_empty())
                    .then_some("高速");
                    (
                        name,
                        Some(
                            effort
                                .into_iter()
                                .chain(fast)
                                .collect::<Vec<_>>()
                                .join(" · "),
                        ),
                    )
                })
                .unwrap_or_else(|| (self.text(T::AgentProfileUnknown).into(), None)),
        }
    }

    pub(super) fn runtime_menu_items(
        &self,
        state: RuntimeMenuState,
        cx: &App,
    ) -> Vec<RuntimeMenuItem> {
        let Some(profile) = self.profile_for_tab(state.tab_id, cx) else {
            return Vec::new();
        };
        let models = self.agents.read(cx).runtime_models();
        match state.view {
            RuntimeMenuView::Root => {
                let mut items = vec![RuntimeMenuItem::Axis {
                    view: RuntimeMenuView::Model,
                    label: self.text(T::ModelAxisLabel),
                    value: if profile.model.is_none() {
                        self.text(T::AgentsIsDefault).into()
                    } else {
                        runtime_options::model_label(profile, &models)
                    },
                }];
                if !runtime_options::reasoning_options(profile, &models).is_empty() {
                    items.push(RuntimeMenuItem::Axis {
                        view: RuntimeMenuView::Effort,
                        label: self.text(T::EffortAxisLabel),
                        value: self.localized_effort_value(profile, &models),
                    });
                }
                if !runtime_options::speed_options(profile, &models).is_empty() {
                    items.push(RuntimeMenuItem::Axis {
                        view: RuntimeMenuView::Speed,
                        label: self.text(T::SpeedAxisLabel),
                        value: match profile.speed {
                            Some(SpeedMode::Fast) => self.ui_label("Fast", "高速"),
                            _ => self.text(T::AgentsIsDefault),
                        }
                        .into(),
                    });
                }
                items
            }
            RuntimeMenuView::Model => {
                let query = self.runtime_model_query(state.tab_id);
                std::iter::once(RuntimeMenuItem::Back(self.text(T::ModelAxisLabel)))
                    .chain(
                        runtime_options::picker_rows(
                            &self.picker_models(state.tab_id, cx),
                            state.runtime,
                            &query,
                        )
                        .into_iter()
                        .map(|row| match row {
                            runtime_options::ModelPickerRow::Heading(provider) => {
                                RuntimeMenuItem::Heading(provider)
                            }
                            runtime_options::ModelPickerRow::Model(model) => {
                                RuntimeMenuItem::Model(model)
                            }
                        }),
                    )
                    .collect()
            }
            RuntimeMenuView::Effort => {
                std::iter::once(RuntimeMenuItem::Back(self.text(T::EffortAxisLabel)))
                    .chain(
                        runtime_options::reasoning_options(profile, &models)
                            .into_iter()
                            .map(RuntimeMenuItem::Effort),
                    )
                    .collect()
            }
            RuntimeMenuView::Speed => {
                std::iter::once(RuntimeMenuItem::Back(self.text(T::SpeedAxisLabel)))
                    .chain(
                        runtime_options::speed_options(profile, &models)
                            .into_iter()
                            .map(RuntimeMenuItem::Speed),
                    )
                    .collect()
            }
        }
    }

    /// Models the tab's picker offers: a session going to Cloud can only pick
    /// an agent the cloud image carries.
    pub(super) fn picker_models(&self, tab_id: TabId, cx: &App) -> Vec<ModelOption> {
        let cloud_chosen = self.cloud_chosen(tab_id, cx);
        self.agents
            .read(cx)
            .runtime_models()
            .into_iter()
            .filter(|model| runtime_options::offered(model.executor, cloud_chosen))
            .collect()
    }

    pub(super) fn runtime_model_query(&self, tab_id: TabId) -> String {
        self.runtime_model_queries
            .get(&tab_id)
            .map(|query| query.trim().to_string())
            .unwrap_or_default()
    }

    /// Show `runtime`'s models in the open model view. A session that has run
    /// keeps its runtime, so the rail cannot move away from it.
    pub(super) fn select_runtime_menu_runtime(
        &mut self,
        tab_id: TabId,
        runtime: BaseCodingAgent,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self
            .runtime_menu
            .filter(|menu| menu.tab_id == tab_id && menu.view == RuntimeMenuView::Model)
        else {
            return;
        };
        let current = self
            .profile_for_tab(tab_id, cx)
            .map(|profile| profile.executor);
        if self.executor_locks(tab_id, cx).runtime_locked && current != Some(runtime) {
            return;
        }
        if let Some(input) = self.runtime_model_search_inputs.get(&tab_id) {
            input.update(cx, |input, cx| input.set_content("", cx));
        }
        self.runtime_model_queries.insert(tab_id, String::new());
        self.runtime_menu = Some(RuntimeMenuState { runtime, ..menu });
        self.highlight_first_runtime_menu_row(tab_id, cx);
    }

    /// Move the model view's highlight to its first pickable row, as after the
    /// query changes.
    pub(super) fn highlight_first_runtime_menu_row(
        &mut self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self
            .runtime_menu
            .filter(|menu| menu.tab_id == tab_id && menu.view == RuntimeMenuView::Model)
        else {
            return;
        };
        let items = self.runtime_menu_items(menu, cx);
        self.runtime_menu = Some(RuntimeMenuState {
            active_index: runtime_menu_step(&items, 0, 1),
            ..menu
        });
        self.runtime_menu_reveal_active.set(true);
        cx.notify();
    }

    /// Tab / Shift+Tab walk the rail, skipping runtimes this session cannot
    /// move to.
    fn cycle_runtime_menu_runtime(&mut self, tab_id: TabId, delta: isize, cx: &mut Context<Self>) {
        let Some(menu) = self.runtime_menu.filter(|menu| menu.tab_id == tab_id) else {
            return;
        };
        if self.executor_locks(tab_id, cx).runtime_locked {
            return;
        }
        let runtimes = runtime_options::picker_runtimes(&self.picker_models(tab_id, cx));
        if runtimes.is_empty() {
            return;
        }
        let at = runtimes
            .iter()
            .position(|runtime| *runtime == menu.runtime)
            .unwrap_or(0) as isize;
        let next = (at + delta).rem_euclid(runtimes.len() as isize) as usize;
        self.select_runtime_menu_runtime(tab_id, runtimes[next], cx);
    }

    pub(super) fn runtime_picker_enabled(&self, tab_id: TabId, cx: &App) -> bool {
        // A remote host runs its own agent and decides its model.
        !self.tab_on_remote_host(tab_id, cx)
            && runtime_options::picker_enabled(
                !self.agents.read(cx).available_executors().is_empty(),
                self.executor_locks(tab_id, cx),
            )
    }

    pub(super) fn toggle_runtime_menu(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        if !self.runtime_picker_enabled(tab_id, cx) {
            return;
        }
        self.composer_tools_menu = None;
        self.references_popover = None;
        self.composer_popovers.remove(&tab_id);
        self.execution_menu = None;
        self.runtime_model_queries.insert(tab_id, String::new());
        if self.runtime_menu.map(|menu| menu.tab_id) != Some(tab_id) {
            self.api.request_agent_models_refresh();
        }
        let runtime = self
            .profile_for_tab(tab_id, cx)
            .map_or(BaseCodingAgent::ClaudeCode, |profile| profile.executor);
        self.runtime_menu = (self.runtime_menu.map(|menu| menu.tab_id) != Some(tab_id)).then_some(
            RuntimeMenuState {
                tab_id,
                view: RuntimeMenuView::Root,
                active_index: 0,
                runtime,
            },
        );
        cx.notify();
    }

    pub(super) fn activate_runtime_menu_item(
        &mut self,
        tab_id: TabId,
        item: RuntimeMenuItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match item {
            RuntimeMenuItem::Axis { view, .. } => {
                self.runtime_model_queries.insert(tab_id, String::new());
                let profile = self.profile_for_tab(tab_id, cx).cloned();
                // The model view opens on the session's runtime with its
                // current model highlighted and scrolled into view.
                let runtimes = runtime_options::picker_runtimes(&self.picker_models(tab_id, cx));
                let runtime = profile
                    .as_ref()
                    .map(|profile| profile.executor)
                    .filter(|executor| runtimes.contains(executor))
                    .or_else(|| runtimes.first().copied())
                    .unwrap_or(BaseCodingAgent::ClaudeCode);
                let mut menu = RuntimeMenuState {
                    tab_id,
                    view,
                    active_index: 1,
                    runtime,
                };
                if view == RuntimeMenuView::Model {
                    let items = self.runtime_menu_items(menu, cx);
                    menu.active_index = items
                        .iter()
                        .position(|item| {
                            matches!(item, RuntimeMenuItem::Model(model)
                            if profile.as_ref().is_some_and(|profile| {
                                profile.executor == model.executor
                                    && profile.model.as_deref() == Some(model.value.as_str())
                            }))
                        })
                        .unwrap_or_else(|| runtime_menu_step(&items, 0, 1));
                    self.runtime_menu_reveal_active.set(true);
                }
                self.runtime_menu = Some(menu);
                // The pinned catalog already contains nine static models, so
                // the original `flatModelOptions.length > 8` gate is always
                // true whenever this view is reachable. Keep the field mounted
                // for dynamic provider catalogs as well.
                if view == RuntimeMenuView::Model {
                    if let Some(input) = self.runtime_model_search_inputs.get(&tab_id) {
                        input.update(cx, |input, cx| input.set_content("", cx));
                        let input = input.clone();
                        window.defer(cx, move |window, cx| {
                            input.read(cx).focus_handle().focus(window, cx);
                        });
                    }
                } else {
                    self.focus.focus(window, cx);
                }
            }
            RuntimeMenuItem::Back(_) => {
                self.runtime_model_queries.insert(tab_id, String::new());
                self.runtime_menu = self.runtime_menu.map(|menu| RuntimeMenuState {
                    view: RuntimeMenuView::Root,
                    active_index: 0,
                    ..menu
                });
                self.focus.focus(window, cx);
            }
            RuntimeMenuItem::Heading(_) => {}
            RuntimeMenuItem::Model(model) => {
                let locks = self.executor_locks(tab_id, cx);
                let Some(current) = self.profile_for_tab(tab_id, cx).cloned() else {
                    return;
                };
                let global = self
                    .agents
                    .read(cx)
                    .global_executor_profile()
                    .cloned()
                    .unwrap_or_else(|| current.clone());
                let selected = runtime_options::select_model(&current, &global, &model, locks);
                self.session_profile_overrides.insert(tab_id, selected);
                self.runtime_menu = None;
                if let Some(composer) = self.composers.get(&tab_id) {
                    composer.read(cx).focus_handle().focus(window, cx);
                }
            }
            RuntimeMenuItem::Effort(effort) => {
                if let Some(profile) = self.profile_override_for_tab(tab_id, cx) {
                    profile.reasoning_effort = Some(effort);
                    self.runtime_menu = None;
                    if let Some(composer) = self.composers.get(&tab_id) {
                        composer.read(cx).focus_handle().focus(window, cx);
                    }
                }
            }
            RuntimeMenuItem::Speed(speed) => {
                if let Some(profile) = self.profile_override_for_tab(tab_id, cx) {
                    profile.speed = Some(speed);
                    self.runtime_menu = None;
                    if let Some(composer) = self.composers.get(&tab_id) {
                        composer.read(cx).focus_handle().focus(window, cx);
                    }
                }
            }
        }
        cx.notify();
    }

    pub(super) fn activate_first_runtime_model(
        &mut self,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self
            .runtime_menu
            .filter(|menu| menu.tab_id == tab_id && menu.view == RuntimeMenuView::Model)
        else {
            return;
        };
        let locks = self.executor_locks(tab_id, cx);
        // The menu already hides runtimes this session cannot move to.
        let first = self
            .runtime_menu_items(menu, cx)
            .into_iter()
            .find(|item| matches!(item, RuntimeMenuItem::Model(_) if !locks.model_locked));
        if let Some(item) = first {
            self.activate_runtime_menu_item(tab_id, item, window, cx);
        }
    }
}

/// The next row from `from` in `delta`'s direction that can take the
/// highlight, staying put at either end. Section headings never take it.
fn runtime_menu_step(items: &[RuntimeMenuItem], from: usize, delta: isize) -> usize {
    let mut index = from as isize;
    loop {
        index += delta;
        match items.get(usize::try_from(index).unwrap_or(usize::MAX)) {
            Some(RuntimeMenuItem::Heading(_)) => continue,
            Some(_) => return index as usize,
            None => return from.min(items.len().saturating_sub(1)),
        }
    }
}

/// Storage key of the app settings document.
const SETTINGS_KEY: &str = "settings/v1";

/// The app settings as stored: the current document version and no
/// recovery notice, which belongs to the load that found it.
pub(super) fn encode_settings(settings: &::settings::AppSettings) -> Result<Vec<u8>, String> {
    settings
        .encode_for_storage()
        .map_err(|error| error.to_string())
}

/// How long a closing window keeps its drivers for writes still on their way
/// to the backend.
const CLOSING_WINDOW_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Runs driver futures on the window thread's foreground executor.
struct ForegroundSpawner(gpui::ForegroundExecutor);

impl crate::services::rt::Spawner for ForegroundSpawner {
    fn is_deterministic(&self) -> bool {
        self.0.scheduler_executor().is_test()
    }
    fn spawn_local(&self, future: futures::future::LocalBoxFuture<'static, ()>) {
        self.0.spawn(future).detach();
    }
}

#[cfg(all(test, unix))]
#[gpui::test]
fn conversation_documents_reach_the_host_with_the_probed_root(cx: &mut gpui::TestAppContext) {
    use crate::shell::test_host::{open_fixture_project, open_window_holding_requests};

    let clock = std::rc::Rc::new(crate::shell::host::ManualClock::new());
    let (shell, mut window, host) = open_window_holding_requests(clock.clone(), "/probe-paths", cx);
    // Deliver the startup feed, including the backend-ready transition.
    let tick = std::time::Duration::from_millis(50);
    clock.advance(tick);
    window.executor().advance_clock(tick);
    window.run_until_parked();
    let project = open_fixture_project(&shell, &mut window);
    let path = "/fixture/docs/星空.pptx";
    window.update(|_, cx| {
        shell.update(cx, |shell, cx| {
            assert!(shell.backend_ready());
            assert_eq!(shell.active_server_project_id(), Some(project));
            shell.open_conversation_file_path(path.into(), None, cx);
        });
    });
    window.run_until_parked();
    assert!(host.external_targets.borrow().is_empty());
    host.answer_held_request(
        200,
        serde_json::json!({
            "results": [{"exists": true, "kind": "file", "root": "/fixture", "absolute_path": path}]
        }),
    );
    window.run_until_parked();
    assert_eq!(
        *host.external_targets.borrow(),
        vec![ui_core::host::ExternalTarget::WorkspaceDocument {
            server_path: path.into(),
            root: "/fixture".into(),
        }]
    );
}

#[cfg(test)]
mod new_session_tests {
    use std::rc::Rc;

    use super::*;
    use crate::shell::test_host::{open_fixture_project, open_window};

    fn active_tab_id(shell: &gpui::Entity<ChroShell>, cx: &mut gpui::VisualTestContext) -> TabId {
        cx.update(|_, cx| {
            shell
                .read(cx)
                .active_surface_tab()
                .map(|tab| tab.id)
                .expect("an active tab")
        })
    }

    fn press_new_session(shell: &gpui::Entity<ChroShell>, cx: &mut gpui::VisualTestContext) {
        cx.update(|_, cx| shell.update(cx, |shell, cx| shell.open_new_session_tab(cx)));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn new_session_reuses_an_unsent_draft(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);

        press_new_session(&shell, cx);
        let draft = active_tab_id(&shell, cx);
        press_new_session(&shell, cx);

        assert_eq!(active_tab_id(&shell, cx), draft);
    }

    #[gpui::test]
    fn new_session_opens_a_fresh_draft_while_a_sent_prompt_awaits_its_task(
        cx: &mut gpui::TestAppContext,
    ) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);

        press_new_session(&shell, cx);
        let sent = active_tab_id(&shell, cx);
        let submitted = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.submit_tab_composer(sent, "Fix the build".into(), cx)
            })
        });
        assert!(submitted, "the prompt was sent");
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(
                shell
                    .sessions
                    .read(cx)
                    .local()
                    .pending_prompts
                    .contains_key(&sent),
                "the task is still being created"
            );
            assert_eq!(shell.task_id_for_tab(sent), None);
        });

        press_new_session(&shell, cx);

        let fresh = active_tab_id(&shell, cx);
        assert_ne!(fresh, sent, "New opens another tab");
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(!shell
                .sessions
                .read(cx)
                .local()
                .pending_prompts
                .contains_key(&fresh));
            assert!(
                !shell.tab_is_sending(fresh, cx),
                "the new draft accepts a prompt"
            );
            assert!(
                shell
                    .sessions
                    .read(cx)
                    .local()
                    .pending_prompts
                    .contains_key(&sent),
                "the sent prompt keeps its tab"
            );
        });
    }

    /// A sent new session becomes the task its own create result names. A
    /// task the stream shows in the same project before that result (another
    /// send's, another client's) never takes over its row.
    #[gpui::test]
    fn a_sent_new_session_becomes_only_the_task_its_create_result_names(
        cx: &mut gpui::TestAppContext,
    ) {
        let (shell, mut window_cx) = opened_window(cx);
        let cx = &mut window_cx;
        press_new_session(&shell, cx);
        let sent = active_tab_id(&shell, cx);
        let submitted = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.submit_tab_composer(sent, "Fix the build".into(), cx)
            })
        });
        assert!(submitted, "the prompt was sent");
        let provisional = cx.update(|_, cx| {
            let shell = shell.read(cx);
            let provisional = shell.sessions.read(cx).local().pending_task_rows[&sent]
                .task
                .id;
            let queued = shell.api.drain_prompts();
            assert_eq!(queued.len(), 1);
            assert_eq!(queued[0].create_task_id, Some(provisional));
            provisional
        });
        let row = |shell: &ChroShell, id: TaskId, cx: &App| {
            shell
                .sessions
                .read(cx)
                .display_tasks()
                .tasks
                .iter()
                .find(|task| task.id == id)
                .cloned()
        };
        let streamed = |shell: &ChroShell, id: u128, title: &str, age: i64, cx: &App| {
            let project = shell.sessions.read(cx).local().pending_task_rows[&sent]
                .task
                .project_id;
            optimistic_new_task_row(
                TabId(Uuid::from_u128(id)),
                project,
                title.into(),
                shell.utc_now() + chrono::Duration::seconds(age),
            )
        };
        let activity = |shell: &ChroShell, id: TaskId, cx: &App| {
            shell.session_activity(&row(shell, id, cx).unwrap(), cx)
        };
        let idle = SessionActivity::Idle(SessionOutcome::New);

        // Even if a server ignores `create_task_id` and streams a task with a
        // different id alongside another client's task before the create
        // result, the send keeps its own provisional row rather than guessing.
        let (own, foreign) = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let own = streamed(shell, 7, "Own", 0, cx);
                let foreign = streamed(shell, 8, "Foreign", 1, cx);
                shell.sessions.update(cx, |sessions, cx| {
                    sessions.list_tasks(vec![own.clone(), foreign.clone()], cx)
                });
                (own, foreign)
            })
        });
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert_eq!(activity(shell, foreign.id, cx), idle);
            assert_eq!(activity(shell, own.id, cx), idle);
            assert_eq!(
                activity(shell, provisional, cx),
                SessionActivity::Running,
                "the send shows as its own provisional row"
            );
            assert_eq!(
                shell.pending_task_route(provisional, cx),
                Some((sent, true))
            );
            assert_eq!(shell.pending_task_route(foreign.id, cx), None);
        });

        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.apply_prompt_dispatch_result(
                    PromptDispatchResult {
                        origin_tab: sent.as_uuid(),
                        status: PromptDispatchStatus::Accepted {
                            task_id: own.id,
                            run_id: backend_protocol::RunId::from_uuid(Uuid::from_u128(9)),
                        },
                    },
                    cx,
                )
            })
        });
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert_eq!(
                row(shell, provisional, cx),
                None,
                "the provisional row is gone"
            );
            assert_eq!(activity(shell, own.id, cx), SessionActivity::Running);
            assert_eq!(activity(shell, foreign.id, cx), idle);
            assert_eq!(shell.pending_task_route(own.id, cx), Some((sent, false)));
            assert_eq!(shell.task_id_for_tab(sent), Some(own.id));
            assert_eq!(shell.session_ui.active_task, Some(own.id));
        });
    }

    /// When the backend creates the task with the send's `create_task_id` and
    /// broadcasts it on the task stream while worktree provisioning is still
    /// running, the sidebar shows one merged row instead of two spinning rows.
    #[gpui::test]
    fn a_streamed_new_session_merges_with_its_provisional_row_before_the_create_result_arrives(
        cx: &mut gpui::TestAppContext,
    ) {
        let (shell, mut window_cx) = opened_window(cx);
        let cx = &mut window_cx;
        press_new_session(&shell, cx);
        let sent = active_tab_id(&shell, cx);
        let submitted = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.submit_tab_composer(sent, "sp版でキーボードが開くが、文字入力する".into(), cx)
            })
        });
        assert!(submitted, "the prompt was sent");

        let (create_task_id, project_id) = cx.update(|_, cx| {
            let shell = shell.read(cx);
            let overlay = &shell.sessions.read(cx).local().pending_task_rows[&sent];
            let queued = shell.api.drain_prompts();
            assert_eq!(queued.len(), 1);
            assert_eq!(queued[0].create_task_id, Some(overlay.task.id));
            (overlay.task.id, overlay.task.project_id)
        });

        // The server inserts the task under `create_task_id` and marks it
        // in-progress before `start_execution_session` finishes worktree setup.
        let (own, foreign) = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let mut own = optimistic_new_task_row(
                    TabId(create_task_id.into_uuid()),
                    project_id,
                    "sp版でキーボードが開くが、文字入力する".into(),
                    shell.utc_now() + chrono::Duration::milliseconds(20),
                );
                own.status = backend_protocol::TaskStatus::InProgress;
                let foreign = optimistic_new_task_row(
                    TabId(Uuid::from_u128(88)),
                    project_id,
                    "Foreign session".into(),
                    shell.utc_now() + chrono::Duration::milliseconds(30),
                );
                shell.sessions.update(cx, |sessions, cx| {
                    sessions.list_tasks(vec![own.clone(), foreign.clone()], cx)
                });
                (own, foreign)
            })
        });

        cx.update(|_, cx| {
            let shell = shell.read(cx);
            let displayed = shell.sessions.read(cx).display_tasks();
            let matching = displayed
                .tasks
                .iter()
                .filter(|task| task.title.starts_with("sp版でキーボードが開くが"))
                .collect::<Vec<_>>();
            assert_eq!(
                matching.len(),
                1,
                "streamed task and optimistic overlay must merge into a single sidebar row: {:?}",
                displayed.tasks
            );
            assert_eq!(matching[0].id, create_task_id);
            assert_eq!(
                shell.session_activity(matching[0], cx),
                SessionActivity::Running
            );
            assert_eq!(
                shell.pending_task_route(create_task_id, cx),
                Some((sent, true))
            );
            assert_eq!(shell.pending_task_route(foreign.id, cx), None);
        });

        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.apply_prompt_dispatch_result(
                    PromptDispatchResult {
                        origin_tab: sent.as_uuid(),
                        status: PromptDispatchStatus::Accepted {
                            task_id: own.id,
                            run_id: backend_protocol::RunId::from_uuid(Uuid::from_u128(99)),
                        },
                    },
                    cx,
                );
                shell
                    .api
                    .publish_task_promotion(crate::services::TaskPromotion {
                        origin_tab: sent.as_uuid(),
                        task: own.clone(),
                    });
            });
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let shell = shell.read(cx);
            let displayed = shell.sessions.read(cx).display_tasks();
            let matching = displayed
                .tasks
                .iter()
                .filter(|task| task.id == create_task_id)
                .count();
            assert_eq!(matching, 1);
            assert_eq!(shell.session_ui.active_task, Some(create_task_id));
            assert_eq!(shell.task_id_for_tab(sent), Some(create_task_id));
        });
    }

    fn active_composer_focused(
        shell: &gpui::Entity<ChroShell>,
        cx: &mut gpui::VisualTestContext,
    ) -> bool {
        cx.update(|window, cx| {
            let shell = shell.read(cx);
            let tab = shell.active_surface_tab().expect("an active tab").id;
            shell
                .composers
                .get(&tab)
                .is_some_and(|composer| composer.read(cx).focus_handle().is_focused(window))
        })
    }

    /// A press of the pointer on the control laid out as `control`, as the
    /// window receives it: the press lands on the workspace first, then the
    /// release runs the control's action.
    fn click(shell: &gpui::Entity<ChroShell>, control: &str, cx: &mut gpui::VisualTestContext) {
        let rect = cx.update(|_, cx| {
            shell
                .read(cx)
                .painted_accessibility
                .laid_out_bounds()
                .get(control)
                .copied()
                .unwrap_or_else(|| panic!("{control} is laid out"))
        });
        cx.simulate_click(
            gpui::point(
                gpui::px((rect.x + rect.width / 2.0) as f32),
                gpui::px((rect.y + rect.height / 2.0) as f32),
            ),
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
    }

    fn opened_window(
        cx: &mut gpui::TestAppContext,
    ) -> (gpui::Entity<ChroShell>, gpui::VisualTestContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        open_fixture_project(&shell, &mut window_cx);
        (shell, window_cx)
    }

    fn home_tab(shell: &gpui::Entity<ChroShell>, cx: &mut gpui::VisualTestContext) -> TabId {
        cx.update(|_, cx| {
            shell
                .read(cx)
                .workspace
                .layout
                .tabs()
                .into_iter()
                .find(|tab| matches!(tab.kind, TabKind::Overview))
                .map(|tab| tab.id)
                .expect("the Home tab")
        })
    }

    #[gpui::test]
    fn workspace_escape_closes_overlays_from_root_focus(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx) = opened_window(cx);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_settings(cx);
                shell.resident.stop_confirm = true;
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let focus = shell.read(cx).focus.clone();
            focus.focus(window, cx);
        });
        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| {
            let shell = shell.read(cx);
            assert!(!shell.resident.stop_confirm);
            assert!(shell.settings_state.settings_modal_open);
            let focus = shell.focus.clone();
            focus.focus(window, cx);
        });
        cx.simulate_keystrokes("escape");
        assert!(!cx.update(|_, cx| shell.read(cx).settings_state.settings_modal_open));
    }

    #[gpui::test]
    fn opening_a_project_puts_the_caret_in_its_home_composer(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx) = opened_window(cx);

        assert!(active_composer_focused(&shell, &mut cx));
    }

    #[gpui::test]
    fn the_home_new_session_row_puts_the_caret_in_the_draft(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx) = opened_window(cx);
        let home = home_tab(&shell, &mut cx);

        click(&shell, "overview.new-session", &mut cx);

        assert_ne!(active_tab_id(&shell, &mut cx), home);
        assert!(active_composer_focused(&shell, &mut cx));
    }

    #[gpui::test]
    fn new_session_on_a_focused_draft_keeps_the_caret(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx) = opened_window(cx);
        press_new_session(&shell, &mut cx);
        assert!(active_composer_focused(&shell, &mut cx));

        press_new_session(&shell, &mut cx);

        assert!(active_composer_focused(&shell, &mut cx));
    }

    #[gpui::test]
    fn the_home_tab_puts_the_caret_in_its_composer(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx) = opened_window(cx);
        let home = home_tab(&shell, &mut cx);
        press_new_session(&shell, &mut cx);

        click(&shell, &format!("tab.activate:{home}"), &mut cx);

        assert_eq!(active_tab_id(&shell, &mut cx), home);
        assert!(active_composer_focused(&shell, &mut cx));
    }

    #[gpui::test]
    fn the_active_home_tab_keeps_the_caret_in_its_composer(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx) = opened_window(cx);
        let home = home_tab(&shell, &mut cx);

        click(&shell, &format!("tab.activate:{home}"), &mut cx);

        assert!(active_composer_focused(&shell, &mut cx));
    }

    #[gpui::test]
    fn the_home_link_puts_the_caret_in_its_composer(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx) = opened_window(cx);
        press_new_session(&shell, &mut cx);

        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_deep_link(crate::deep_link::DeepLinkTarget::Home, cx)
            })
        });
        cx.run_until_parked();

        assert!(active_composer_focused(&shell, &mut cx));
    }
}
