//! Shared UI of Chro: views, controllers, layout and the service drivers,
//! programmed against the portable host contract (`ui_core::host`). Each
//! host (the desktop app, the browser client) injects its adapters; nothing
//! here selects a GPUI platform, starts a server or touches the operating
//! system.

pub mod accessibility;
pub mod activation;
pub mod agent_launch_settings;
pub mod agent_status;
pub mod approval_ui;
pub mod automations;
pub mod beta_features;
pub mod changelog;
pub mod cli_registration;
pub mod cloud_sessions;
pub mod color_picker;
pub mod deep_link;
pub mod developer_events;
pub mod diagnostic_text;
pub mod dictation_flow;
pub mod diff_model;
pub mod directory_tree;
pub mod document_selection;
pub mod drafts;
pub mod edge;
pub mod external_navigation;
pub mod feedback;
pub mod file_type_icons;
pub mod files_state;
pub mod git_error;
pub mod hydration;
pub mod icons;
pub mod inbox;
pub mod input_chrome;
pub mod json_editor;
pub mod mcp_settings;
pub mod mermaid;
pub mod metrics;
pub mod mobile_pairing;
pub mod motion;
pub mod onboarding;
pub mod open_in;
pub mod open_projects;
pub mod open_target;
pub mod palette;
pub mod panel_history;
#[cfg(feature = "parity-probe")]
pub mod parity_probe;
pub mod performance_host;
pub mod persistence;
pub mod product;
pub mod project_history;
pub mod prompt_input;
pub mod relation_connector;
pub mod remote_hosts;
pub mod render;
pub mod review_state;
pub mod runtime_options;
pub mod search_suggestions;
pub mod services;
pub mod session_card;
pub mod session_dnd;
pub mod session_grouping;
pub mod session_icons;
pub mod session_label;
pub mod session_preferences;
pub mod session_queue;
pub mod session_read_state;
pub mod session_relations;
pub mod session_rows;
pub mod session_run_state;
pub mod settings_policy;
pub mod settings_view;
pub mod shell;
pub mod sidebar_view;
pub mod stored_document;
pub mod surface_slot;
pub mod tab_shortcuts;
pub mod task_notifications;
pub mod updater;
pub mod user_content;
pub mod user_images;
pub mod voice_reason;
pub mod workspace_actions;
pub mod workspace_shell;

pub use shell::{init, open, ChroShell, ShellOptions};
