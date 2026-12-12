//! First-launch onboarding state and GPUI surface.
//!
//! The step sequence deliberately mirrors the pinned desktop source. Welcome
//! is an introduction rather than a persisted setup step, and the current step
//! never survives a close/relaunch.

use crate::motion::{SurfaceMotionExt as _, TweenExt as _};
use gpui::prelude::*;
use gpui::{div, px, AnyElement, ClickEvent, FontWeight, SharedString, Window};
use std::rc::Rc;

use backend_protocol::BaseCodingAgent;
use ui_core::i18n::{Locale, MessageKey as M};

use crate::agent_status::SkillState;
use crate::icons::{agent_logo, chro_symbol, icon};
use crate::palette as p;

pub const CURRENT_COMPLETE_KEY: &str = "chro:onboarding:v1:complete";
pub const LEGACY_COMPLETE_KEY: &str = "chro:setup-onboarding-complete";
pub const SELECTED_EXECUTOR_KEY: &str = "chro:selected-executor";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OnboardingStep {
    #[default]
    Welcome,
    Agent,
    Capabilities,
    Theme,
    Workspace,
}

pub const STEP_ORDER: [OnboardingStep; 4] = [
    OnboardingStep::Agent,
    OnboardingStep::Capabilities,
    OnboardingStep::Theme,
    OnboardingStep::Workspace,
];

/// What the capabilities step offers, each behind its own switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapabilitySelection {
    /// Register `chro` as a command in the person's own terminal.
    pub command: bool,
    /// Install the agent skill so agents know to use chro.
    pub skill: bool,
}

impl Default for CapabilitySelection {
    fn default() -> Self {
        Self {
            command: true,
            skill: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapabilityAction {
    RegisterCommand,
    InstallSkill,
}

/// What Continue does on the capabilities step: only what is switched on and
/// not already done. A conflict is reported, never forced past, and nothing
/// is written while the state is unknown.
pub fn capability_actions(
    selection: CapabilitySelection,
    command_registers_on_continue: bool,
    skill_state: SkillState,
) -> Vec<CapabilityAction> {
    let mut actions = Vec::new();
    if selection.command && command_registers_on_continue {
        actions.push(CapabilityAction::RegisterCommand);
    }
    if selection.skill && skill_state.installable() {
        actions.push(CapabilityAction::InstallSkill);
    }
    actions
}

/// The welcome copy, counting the setup steps from `STEP_ORDER` so the
/// sentence cannot drift from the sequence.
pub fn welcome_description(locale: Locale) -> String {
    let count = STEP_ORDER.len();
    let word = match locale {
        Locale::En => ["One", "Two", "Three", "Four", "Five"]
            .get(count - 1)
            .map_or_else(|| count.to_string(), |word| (*word).to_owned()),
        Locale::Ja => count.to_string(),
    };
    locale.format(M::OnboardingWelcomeDescription, &[("count", &word)])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnboardingKeyAction {
    Complete,
    Continue,
}

/// Screen-local keyboard contract from the pinned flow. Both Cmd and Ctrl are
/// accepted on every platform, matching the web listener's metaKey/ctrlKey
/// check, while ordinary keys remain available to native focus navigation.
pub fn key_action(
    key: &str,
    control: bool,
    platform: bool,
    step: OnboardingStep,
    can_continue: bool,
) -> Option<OnboardingKeyAction> {
    if key.eq_ignore_ascii_case("escape") {
        return Some(OnboardingKeyAction::Complete);
    }
    if matches!(key.to_ascii_lowercase().as_str(), "enter" | "return")
        && (control || platform)
        && matches!(
            step,
            OnboardingStep::Agent | OnboardingStep::Capabilities | OnboardingStep::Theme
        )
        && can_continue
    {
        return Some(OnboardingKeyAction::Continue);
    }
    None
}

impl OnboardingStep {
    pub fn next(self) -> Option<Self> {
        match self {
            Self::Welcome => Some(Self::Agent),
            Self::Agent => Some(Self::Capabilities),
            Self::Capabilities => Some(Self::Theme),
            Self::Theme => Some(Self::Workspace),
            Self::Workspace => None,
        }
    }

    pub fn previous(self) -> Option<Self> {
        match self {
            Self::Welcome => None,
            Self::Agent => Some(Self::Welcome),
            Self::Capabilities => Some(Self::Agent),
            Self::Theme => Some(Self::Capabilities),
            Self::Workspace => Some(Self::Theme),
        }
    }

    pub fn progress(self) -> Option<(usize, usize)> {
        STEP_ORDER
            .iter()
            .position(|step| *step == self)
            .map(|index| (index, STEP_ORDER.len()))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OnboardingState {
    pub hydrated: bool,
    pub open: bool,
    pub step: OnboardingStep,
    pub selected_executor: Option<BaseCodingAgent>,
    pub agent_save_pending: bool,
    /// Continue on the capabilities step is applying what is switched on.
    pub capability_setup_pending: bool,
    pub capabilities: CapabilitySelection,
    pub workspace_open_pending: bool,
    pub error: Option<String>,
}

impl OnboardingState {
    pub fn hydrate(
        &mut self,
        values: &serde_json::Map<String, serde_json::Value>,
    ) -> CompletionMigration {
        let current = values
            .get(CURRENT_COMPLETE_KEY)
            .and_then(serde_json::Value::as_bool)
            == Some(true);
        let legacy = values
            .get(LEGACY_COMPLETE_KEY)
            .and_then(serde_json::Value::as_bool)
            == Some(true);
        self.hydrated = true;
        self.open = !(current || legacy);
        self.step = OnboardingStep::Welcome;
        match (current, legacy) {
            (false, true) => CompletionMigration::WriteCurrent,
            (true, false) => CompletionMigration::WriteLegacy,
            _ => CompletionMigration::None,
        }
    }

    pub fn reopen(&mut self) {
        self.hydrated = true;
        self.open = true;
        self.step = OnboardingStep::Welcome;
        self.selected_executor = None;
        self.agent_save_pending = false;
        self.capability_setup_pending = false;
        self.capabilities = CapabilitySelection::default();
        self.workspace_open_pending = false;
        self.error = None;
    }

    pub fn complete(&mut self) {
        self.open = false;
        self.step = OnboardingStep::Welcome;
        self.agent_save_pending = false;
        self.capability_setup_pending = false;
        self.workspace_open_pending = false;
        self.error = None;
    }

    pub fn is_complete(values: &serde_json::Map<String, serde_json::Value>) -> bool {
        [CURRENT_COMPLETE_KEY, LEGACY_COMPLETE_KEY]
            .iter()
            .any(|key| values.get(*key).and_then(serde_json::Value::as_bool) == Some(true))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionMigration {
    None,
    WriteCurrent,
    WriteLegacy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentDetection {
    Checking,
    Installed(Option<String>),
    Missing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentChoice {
    pub executor: BaseCodingAgent,
    pub label: &'static str,
    pub detection: AgentDetection,
}

pub struct OnboardingView {
    pub locale: Locale,
    pub state: OnboardingState,
    pub can_skip_welcome: bool,
    pub theme: ui_core::ThemeMode,
    pub agents: Vec<AgentChoice>,
    pub git_detection: AgentDetection,
    pub cli_error: Option<String>,
    pub project_error: Option<String>,
    /// Built by the shell only on the capabilities step.
    pub capability_controls: Option<CapabilityControls>,
    /// Continue would apply at least one capability.
    pub setup_on_continue: bool,
    /// A registration or skill install is running, from any surface.
    pub capability_busy: bool,
}

/// The shell's status controls for each capability, already told to hide the
/// action Continue performs so the same write is never offered twice.
pub struct CapabilityControls {
    pub skill: AnyElement,
    pub command: AnyElement,
}

type OnboardingClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut gpui::App)>;
type SharedOnboardingClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut gpui::App)>;
/// A click handler that also receives which agent card it fired for.
pub type OnboardingAgentClick = Box<dyn Fn(BaseCodingAgent, &mut Window, &mut gpui::App)>;
type SharedOnboardingAgentClick = Rc<dyn Fn(BaseCodingAgent, &mut Window, &mut gpui::App)>;

fn boxed_click(click: SharedOnboardingClick) -> OnboardingClick {
    Box::new(move |event, window, cx| click(event, window, cx))
}

fn agent_click(click: SharedOnboardingAgentClick, executor: BaseCodingAgent) -> OnboardingClick {
    Box::new(move |_event, window, cx| click(executor, window, cx))
}

/// Where the "Install guide" affordances send the user for each agent CLI.
pub fn install_guide_url(executor: BaseCodingAgent) -> &'static str {
    match executor {
        BaseCodingAgent::ClaudeCode => "https://docs.anthropic.com/en/docs/claude-code/overview",
        BaseCodingAgent::Codex => "https://developers.openai.com/codex",
        BaseCodingAgent::Pi => "https://www.npmjs.com/package/@earendil-works/pi-coding-agent",
        BaseCodingAgent::Gemini => "https://geminicli.com/docs/",
        BaseCodingAgent::Grok => "https://x.ai/cli",
        BaseCodingAgent::Antigravity => "https://antigravity.google/docs/cli/install",
        BaseCodingAgent::Hermes => "https://hermes-agent.nousresearch.com/docs/",
    }
}

pub struct OnboardingCallbacks {
    pub on_close: OnboardingClick,
    pub on_get_started: OnboardingClick,
    pub on_back: OnboardingClick,
    pub on_skip: OnboardingClick,
    pub on_continue: OnboardingClick,
    pub on_select_agent: OnboardingAgentClick,
    pub on_agent_guide: OnboardingAgentClick,
    pub on_retry_agents: OnboardingClick,
    pub on_toggle_skill: OnboardingClick,
    pub on_toggle_command: OnboardingClick,
    pub on_system_theme: OnboardingClick,
    pub on_light_theme: OnboardingClick,
    pub on_dark_theme: OnboardingClick,
    pub on_open_workspace: OnboardingClick,
}

pub fn onboarding_overlay(view: OnboardingView, callbacks: OnboardingCallbacks) -> AnyElement {
    let OnboardingCallbacks {
        on_close,
        on_get_started,
        on_back,
        on_skip,
        on_continue,
        on_select_agent,
        on_agent_guide,
        on_retry_agents,
        on_toggle_skill,
        on_toggle_command,
        on_system_theme,
        on_light_theme,
        on_dark_theme,
        on_open_workspace,
    } = callbacks;
    let on_skip: SharedOnboardingClick = on_skip.into();
    let on_close: SharedOnboardingClick = on_close.into();
    let state = view.state.clone();
    let step = state.step;
    let locale = view.locale;
    let continue_label = if state.agent_save_pending {
        locale.text(M::OnboardingSaving)
    } else if view.setup_on_continue {
        locale.text(M::OnboardingSetUpAndContinue)
    } else {
        locale.text(M::OnboardingContinue)
    };
    let can_continue = step != OnboardingStep::Agent || state.selected_executor.is_some();
    let continue_disabled = !can_continue
        || state.agent_save_pending
        || state.capability_setup_pending
        || (step == OnboardingStep::Capabilities && view.capability_busy);

    let content = match step {
        OnboardingStep::Welcome => welcome_content(
            locale,
            view.can_skip_welcome,
            on_get_started,
            boxed_click(on_skip.clone()),
        ),
        OnboardingStep::Agent => {
            agent_content(&view, on_select_agent, on_agent_guide, on_retry_agents)
        }
        OnboardingStep::Capabilities => capabilities_content(
            locale,
            state.capabilities,
            view.capability_controls,
            on_toggle_skill,
            on_toggle_command,
        ),
        OnboardingStep::Theme => theme_content(
            locale,
            view.theme,
            on_system_theme,
            on_light_theme,
            on_dark_theme,
        ),
        OnboardingStep::Workspace => workspace_content(
            locale,
            state.workspace_open_pending,
            view.project_error,
            on_open_workspace,
        ),
    };

    let card = div()
        .id("onboarding-dialog")
        .relative()
        .w(px(512.0))
        .max_h(px(690.0))
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(12.0))
        .border_1()
        .border_color(p::card_border())
        .bg(p::card_bg())
        .shadow_xl()
        .on_click(|_event, _window, cx| cx.stop_propagation())
        .child(crate::shell::laid_out(
            vec!["onboarding.close".into()],
            div()
                .id("onboarding-close")
                .absolute()
                .top(px(12.0))
                .right(px(12.0))
                .size(px(28.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .cursor_pointer()
                .hover(|style| style.bg(p::hover()))
                .on_click(boxed_click(on_close.clone()))
                .child(icon("x", 15.0, p::muted())),
        ))
        .when(step != OnboardingStep::Welcome, |card| {
            card.child(onboarding_header(locale, step))
        })
        .child(crate::motion::ViewportHeightLimit {
            inset: 0.0,
            fraction: 0.52,
            maximum: f32::MAX,
            element: div()
                .id("onboarding-content-scroll")
                .min_h_0()
                .overflow_y_scroll()
                .px(px(if step == OnboardingStep::Welcome {
                    32.0
                } else {
                    24.0
                }))
                .py(px(if step == OnboardingStep::Welcome {
                    32.0
                } else {
                    20.0
                }))
                .child(content),
        })
        .when(step != OnboardingStep::Welcome, |card| {
            card.child(onboarding_footer(
                locale,
                step,
                continue_label,
                continue_disabled,
                on_back,
                boxed_click(on_skip),
                on_continue,
            ))
        });

    div()
        .id("onboarding-backdrop")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .p(px(24.0))
        .backdrop_motion(p::backdrop())
        .on_click(boxed_click(on_close))
        .child(crate::shell::probe_region(
            "onboarding-dialog",
            crate::shell::laid_out(
                vec!["overlay.onboarding".into()],
                card.dialog_content_motion(),
            ),
        ))
        .into_any_element()
}

fn onboarding_header(locale: Locale, step: OnboardingStep) -> AnyElement {
    let (title, subtitle) = match step {
        OnboardingStep::Agent => (
            locale.text(M::OnboardingAgentTitle),
            locale.text(M::OnboardingAgentSubtitle),
        ),
        OnboardingStep::Capabilities => (
            locale.text(M::OnboardingCapabilitiesTitle),
            locale.text(M::OnboardingCapabilitiesSubtitle),
        ),
        OnboardingStep::Theme => (
            locale.text(M::OnboardingThemeTitle),
            locale.text(M::OnboardingThemeSubtitle),
        ),
        OnboardingStep::Workspace => (
            locale.text(M::OnboardingWorkspaceTitle),
            locale.text(M::OnboardingWorkspaceSubtitle),
        ),
        OnboardingStep::Welcome => unreachable!("welcome has its own header"),
    };
    let (index, total) = step.progress().expect("setup step has progress");
    div()
        .flex_none()
        .px(px(24.0))
        .pt(px(22.0))
        .pr(px(52.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .children(STEP_ORDER.iter().enumerate().map(|(item, _)| {
                    div()
                        .id(("onboarding-progress", item))
                        .h(px(4.0))
                        .rounded(px(2.0))
                        .bg(if item == index {
                            p::text()
                        } else if item < index {
                            p::muted()
                        } else {
                            p::card_border()
                        })
                        .tween(
                            ("onboarding-progress-width", item),
                            if item == index { 32.0 } else { 20.0 },
                            |bar, width| bar.w(px(width)),
                        )
                }))
                .child(
                    div()
                        .ml(px(6.0))
                        .text_size(px(12.0))
                        .text_color(p::muted())
                        .child(match locale {
                            Locale::En => format!("{} of {total}", index + 1),
                            Locale::Ja => format!("{} / {total}", index + 1),
                        }),
                ),
        )
        .child(
            div()
                .mt(px(18.0))
                .text_size(px(20.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(
            div()
                .mt(px(6.0))
                .max_w(px(430.0))
                .text_size(px(13.0))
                .line_height(px(18.0))
                .text_color(p::muted())
                .child(subtitle),
        )
        .into_any_element()
}

fn welcome_content(
    locale: Locale,
    can_skip: bool,
    on_get_started: OnboardingClick,
    on_skip: OnboardingClick,
) -> AnyElement {
    div()
        .min_h(px(356.0))
        .px(px(24.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .text_align(gpui::TextAlign::Center)
        .child(
            div()
                .size(px(64.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(16.0))
                .border_1()
                .border_color(p::card_border())
                .bg(p::hover())
                .child(chro_symbol(36.0)),
        )
        .child(
            div()
                .mt(px(24.0))
                .text_size(px(30.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(locale.text(M::OnboardingWelcomeTitle)),
        )
        .child(
            div()
                .mt(px(12.0))
                .max_w(px(410.0))
                .text_size(px(15.0))
                .line_height(px(23.0))
                .text_color(p::muted())
                .child(welcome_description(locale)),
        )
        .child(crate::shell::laid_out(
            vec!["onboarding.get-started".into()],
            onboarding_button(
                "onboarding-get-started",
                locale.text(M::OnboardingGetStarted),
                true,
                false,
                on_get_started,
            )
            .mt(px(32.0))
            .h(px(40.0))
            .w(px(256.0))
            .justify_center(),
        ))
        .when(can_skip, |root| {
            root.child(crate::shell::laid_out(
                vec!["overlay.onboarding.skip-existing".into()],
                div()
                    .id("onboarding-skip-existing")
                    .mt(px(12.0))
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .text_size(px(13.0))
                    .text_color(p::muted())
                    .hover(|style| style.text_color(p::text()).bg(p::hover()))
                    .on_click(on_skip)
                    .child(locale.text(M::OnboardingAlreadyConfigured)),
            ))
        })
        .into_any_element()
}

fn agent_content(
    view: &OnboardingView,
    on_select_agent: OnboardingAgentClick,
    on_agent_guide: OnboardingAgentClick,
    on_retry: OnboardingClick,
) -> AnyElement {
    let on_select_agent: SharedOnboardingAgentClick = on_select_agent.into();
    let on_agent_guide: SharedOnboardingAgentClick = on_agent_guide.into();
    let cards = view
        .agents
        .iter()
        .enumerate()
        .map(|(index, choice)| {
            agent_card(
                view.locale,
                index,
                choice,
                view.state.selected_executor == Some(choice.executor),
                agent_click(on_select_agent.clone(), choice.executor),
                agent_click(on_agent_guide.clone(), choice.executor),
            )
        })
        .collect::<Vec<_>>();
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p::muted())
                .child(view.locale.text(M::OnboardingToolsSection)),
        )
        .child(tool_card(view.locale, &view.git_detection))
        .child(
            div()
                .mt(px(12.0))
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p::muted())
                .child(view.locale.text(M::OnboardingAgentSection)),
        )
        .children(cards)
        .child(
            div()
                .mt(px(5.0))
                .text_size(px(12.0))
                .line_height(px(19.0))
                .text_color(p::muted())
                .child(view.locale.text(M::OnboardingInstallHelp)),
        )
        .when_some(view.cli_error.clone(), |root, error| {
            root.child(
                div()
                    .mt(px(5.0))
                    .p(px(9.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .rounded(px(6.0))
                    .bg(p::error_bg())
                    .text_size(px(12.0))
                    .text_color(p::error_text())
                    .child(div().min_w_0().flex_1().child(error))
                    .child(crate::shell::laid_out(
                        vec!["onboarding.agent-retry".into()],
                        onboarding_button(
                            "onboarding-agent-retry",
                            view.locale.text(M::OnboardingRetry),
                            false,
                            false,
                            on_retry,
                        )
                        .h(px(26.0)),
                    )),
            )
        })
        .when_some(view.state.error.clone(), |root, error| {
            root.child(
                div()
                    .mt(px(5.0))
                    .text_size(px(11.0))
                    .text_color(p::error_text())
                    .child(error),
            )
        })
        .into_any_element()
}

fn detection_description(
    locale: Locale,
    detection: &AgentDetection,
    fallback: &str,
    missing: &str,
) -> String {
    match detection {
        AgentDetection::Installed(Some(version)) => {
            let version = crate::settings_policy::normalize_tool_version(version)
                .unwrap_or_else(|| version.trim_start_matches('v').to_owned());
            match locale {
                Locale::En => format!("Detected · v{version}"),
                Locale::Ja => format!("検出済み · v{version}"),
            }
        }
        AgentDetection::Checking | AgentDetection::Installed(None) => fallback.into(),
        AgentDetection::Missing => missing.into(),
    }
}

fn tool_card(locale: Locale, detection: &AgentDetection) -> AnyElement {
    let fallback = locale.text(M::OnboardingVersionControl);
    let description = detection_description(locale, detection, fallback, fallback);
    let status = match detection {
        AgentDetection::Checking => div()
            .size(px(16.0))
            .flex_none()
            .child(crate::icons::spinner(16.0, p::muted()))
            .into_any_element(),
        AgentDetection::Installed(_) => div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(p::added())
            .child(icon("check", 13.0, p::added()))
            .child(locale.text(M::OnboardingInstalled))
            .into_any_element(),
        AgentDetection::Missing => div()
            .flex_none()
            .text_size(px(12.0))
            .text_color(p::muted())
            .child(locale.text(M::OnboardingNotInstalled))
            .into_any_element(),
    };
    div()
        .id("onboarding-tool-git")
        .min_h(px(66.0))
        .flex()
        .items_center()
        .gap(px(12.0))
        .p(px(16.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(p::card_border())
        .bg(p::canvas())
        .child(
            div()
                .size(px(32.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(icon("git-branch", 20.0, p::muted())),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .child("Git"),
                )
                .child(
                    div()
                        .mt(px(2.0))
                        .text_size(px(12.0))
                        .text_color(p::muted())
                        .child(description),
                ),
        )
        .child(status)
        .into_any_element()
}

fn agent_card(
    locale: Locale,
    index: usize,
    choice: &AgentChoice,
    selected: bool,
    on_select: OnboardingClick,
    on_guide: OnboardingClick,
) -> AnyElement {
    let fallback = match choice.executor {
        BaseCodingAgent::ClaudeCode => "Anthropic CLI agent",
        BaseCodingAgent::Codex => "OpenAI CLI agent",
        BaseCodingAgent::Pi => "pi CLI agent",
        BaseCodingAgent::Gemini => "Google CLI agent",
        BaseCodingAgent::Grok => "xAI CLI agent",
        BaseCodingAgent::Antigravity => "Google CLI agent",
        BaseCodingAgent::Hermes => "Nous Research agent",
    };
    let description = detection_description(
        locale,
        &choice.detection,
        fallback,
        locale.text(M::OnboardingNotInstalled),
    );
    let detection_status = match &choice.detection {
        AgentDetection::Checking => div()
            .size(px(16.0))
            .flex_none()
            .child(crate::icons::spinner(16.0, p::muted()))
            .into_any_element(),
        AgentDetection::Installed(_) => div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(p::added())
            .child(icon("check", 13.0, p::added()))
            .child(locale.text(M::OnboardingInstalled))
            .into_any_element(),
        AgentDetection::Missing => crate::shell::laid_out(
            vec![format!(
                "onboarding.agent-guide:{}",
                choice.executor.cli_name()
            )],
            onboarding_button(
                SharedString::from(format!("onboarding-agent-guide-{index}")),
                locale.text(M::OnboardingInstallGuide),
                false,
                false,
                on_guide,
            )
            .h(px(32.0)),
        ),
    };
    let executor_name = choice.executor.to_string();
    div()
        .id(SharedString::from(format!("onboarding-agent-{index}")))
        .min_h(px(66.0))
        .flex()
        .items_center()
        .gap(px(12.0))
        .p(px(16.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if selected {
            p::blue()
        } else {
            p::card_border()
        })
        .bg(if selected {
            p::primary_alpha(0.08)
        } else {
            p::canvas()
        })
        .child(crate::shell::laid_out(
            vec![format!("onboarding.agent:{}", choice.executor.cli_name())],
            div()
                .id(SharedString::from(format!(
                    "onboarding-agent-select-{index}"
                )))
                .min_w_0()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(12.0))
                .cursor_pointer()
                .on_click(on_select)
                .child(
                    div()
                        .size(px(15.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(if selected { p::blue() } else { p::muted() })
                        .when(selected, |radio| {
                            radio.child(div().size(px(7.0)).rounded(px(4.0)).bg(p::blue()))
                        }),
                )
                .child(
                    div()
                        .size(px(32.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            agent_logo(Some(&executor_name), 20.0, p::muted()).unwrap_or_else(
                                || icon("asterisk", 18.0, p::muted()).into_any_element(),
                            ),
                        ),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .text_size(px(14.0))
                                .font_weight(FontWeight::MEDIUM)
                                .child(choice.label),
                        )
                        .child(
                            div()
                                .mt(px(2.0))
                                .text_size(px(12.0))
                                .text_color(p::muted())
                                .child(description),
                        ),
                ),
        ))
        .child(detection_status)
        .into_any_element()
}

/// Choose what to set up for agents, each behind its own switch. Nothing is
/// written until Continue, and only what is switched on is applied. Both stay
/// available afterwards in the title-bar Agent status menu.
fn capabilities_content(
    locale: Locale,
    selection: CapabilitySelection,
    controls: Option<CapabilityControls>,
    on_toggle_skill: OnboardingClick,
    on_toggle_command: OnboardingClick,
) -> AnyElement {
    let (skill_control, command_control) = controls
        .map(|controls| (Some(controls.skill), Some(controls.command)))
        .unwrap_or_default();
    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(crate::shell::laid_out(
            vec!["onboarding.capability:skill".into()],
            capability_card(
                "onboarding-capability-skill",
                "book-open",
                locale.text(M::OnboardingSkillTitle),
                locale.text(M::OnboardingSkillDescription),
                selection.skill,
                on_toggle_skill,
                skill_control,
            ),
        ))
        .child(crate::shell::laid_out(
            vec!["onboarding.capability:command".into()],
            capability_card(
                "onboarding-capability-command",
                "terminal",
                locale.text(M::OnboardingCommandTitle),
                locale.text(M::OnboardingCommandDescription),
                selection.command,
                on_toggle_command,
                command_control,
            ),
        ))
        .child(
            div()
                .text_align(gpui::TextAlign::Center)
                .text_size(px(12.0))
                .text_color(p::muted())
                .child(locale.text(M::OnboardingCapabilitiesHint)),
        )
        .into_any_element()
}

fn capability_card(
    id: &'static str,
    icon_name: &'static str,
    title: &'static str,
    description: &'static str,
    checked: bool,
    on_toggle: OnboardingClick,
    control: Option<AnyElement>,
) -> AnyElement {
    div()
        .id(id)
        .p(px(16.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(p::card_border())
        .bg(p::canvas())
        .flex()
        .items_start()
        .gap(px(14.0))
        .child(
            div()
                .size(px(40.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.0))
                .bg(p::hover())
                .child(icon(icon_name, 20.0, p::muted())),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(12.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(
                                    div()
                                        .text_size(px(14.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .mt(px(2.0))
                                        .text_size(px(12.0))
                                        .line_height(px(19.0))
                                        .text_color(p::muted())
                                        .child(inline_code_text(description)),
                                ),
                        )
                        .child(crate::settings_view::switch(
                            SharedString::from(format!("{id}-switch")),
                            checked,
                            false,
                            on_toggle,
                        )),
                )
                .when(checked, |body| body.children(control)),
        )
        .into_any_element()
}

/// Copy whose backtick-quoted spans are commands, set in the monospace face.
fn inline_code_text(text: &'static str) -> gpui::StyledText {
    let mut plain = String::with_capacity(text.len());
    let mut runs = Vec::new();
    for (index, segment) in text.split('`').enumerate() {
        if segment.is_empty() {
            continue;
        }
        plain.push_str(segment);
        let (font, color) = if index % 2 == 1 {
            (p::mono_font(), p::text())
        } else {
            (p::ui_font(), p::muted())
        };
        runs.push(gpui::TextRun {
            len: segment.len(),
            font,
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }
    gpui::StyledText::new(plain).with_runs(runs)
}

fn theme_content(
    locale: Locale,
    current: ui_core::ThemeMode,
    on_system: OnboardingClick,
    on_light: OnboardingClick,
    on_dark: OnboardingClick,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(
            div()
                .flex()
                .gap(px(12.0))
                .child(crate::shell::laid_out(
                    vec!["onboarding.theme:dark".into()],
                    theme_tile(
                        "onboarding-theme-dark",
                        locale.text(M::AppearanceDark),
                        ui_core::ThemeMode::Dark,
                        current,
                        0x1c1d21,
                        0x2b2d31,
                        0x4ba3ec,
                        on_dark,
                    ),
                ))
                .child(crate::shell::laid_out(
                    vec!["onboarding.theme:light".into()],
                    theme_tile(
                        "onboarding-theme-light",
                        locale.text(M::AppearanceLight),
                        ui_core::ThemeMode::Light,
                        current,
                        0xffffff,
                        0xe6e8ec,
                        0x1b75c2,
                        on_light,
                    ),
                ))
                .child(crate::shell::laid_out(
                    vec!["onboarding.theme:system".into()],
                    theme_tile(
                        "onboarding-theme-system",
                        locale.text(M::AppearanceSystem),
                        ui_core::ThemeMode::System,
                        current,
                        0x0d0e10,
                        0x26272c,
                        0x4ba3ec,
                        on_system,
                    ),
                )),
        )
        .child(
            div()
                .text_align(gpui::TextAlign::Center)
                .text_size(px(12.0))
                .text_color(p::muted())
                .child(locale.text(M::OnboardingThemeHint)),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn theme_tile(
    id: &'static str,
    label: &'static str,
    value: ui_core::ThemeMode,
    current: ui_core::ThemeMode,
    surface: u32,
    line: u32,
    accent: u32,
    on_click: OnboardingClick,
) -> AnyElement {
    let selected = value == current;
    div()
        .id(id)
        .min_w_0()
        .flex_1()
        .overflow_hidden()
        .rounded(px(8.0))
        .border_1()
        .border_color(if selected {
            p::blue()
        } else {
            p::card_border()
        })
        .cursor_pointer()
        .hover(|style| style.border_color(p::blue()))
        .on_click(on_click)
        .child(
            div()
                .h(px(98.0))
                .p(px(12.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .bg(gpui::rgb(surface))
                .child(
                    div()
                        .w_3_5()
                        .h(px(7.0))
                        .rounded(px(3.0))
                        .bg(gpui::rgb(line)),
                )
                .child(
                    div()
                        .w_2_5()
                        .h(px(7.0))
                        .rounded(px(3.0))
                        .bg(gpui::rgb(line)),
                )
                .child(
                    div()
                        .mt_auto()
                        .w_4_5()
                        .h(px(20.0))
                        .rounded(px(4.0))
                        .bg(gpui::rgb(accent)),
                ),
        )
        .child(
            div()
                .h(px(34.0))
                .px(px(12.0))
                .flex()
                .items_center()
                .justify_between()
                .border_t_1()
                .border_color(p::card_border())
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .when(value == ui_core::ThemeMode::Light, |row| {
                    row.bg(gpui::rgb(0xf6f7f9)).text_color(gpui::rgb(0x17181b))
                })
                .child(label)
                .when(selected, |row| row.child(icon("check", 13.0, p::blue()))),
        )
        .into_any_element()
}

fn workspace_content(
    locale: Locale,
    pending: bool,
    error: Option<String>,
    on_open: OnboardingClick,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(crate::shell::laid_out(
            vec!["onboarding.open-workspace".into()],
            div()
                .id("onboarding-open-workspace")
                .min_h(px(76.0))
                .p(px(16.0))
                .flex()
                .items_center()
                .gap(px(14.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(p::card_border())
                .bg(p::canvas())
                .when(!pending, |row| {
                    row.cursor_pointer()
                        .hover(|style| style.border_color(p::blue()))
                })
                .when(pending, |row| row.opacity(0.65))
                .on_click(on_open)
                .child(
                    div()
                        .size(px(40.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(8.0))
                        .bg(p::hover())
                        .child(if pending {
                            crate::icons::spinner(20.0, p::muted())
                        } else {
                            icon("folder", 20.0, p::muted()).into_any_element()
                        }),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .text_size(px(14.0))
                                .font_weight(FontWeight::MEDIUM)
                                .child(if pending {
                                    locale.text(M::OnboardingOpeningProject)
                                } else {
                                    locale.text(M::OnboardingOpenFolder)
                                }),
                        )
                        .child(
                            div()
                                .mt(px(3.0))
                                .text_size(px(12.0))
                                .text_color(p::muted())
                                .child(locale.text(M::OnboardingOpenFolderDescription)),
                        ),
                )
                .child(icon("chevron-right", 15.0, p::muted())),
        ))
        .child(
            div()
                .text_align(gpui::TextAlign::Center)
                .text_size(px(12.0))
                .text_color(p::muted())
                .child(locale.text(M::OnboardingWorktreeHint)),
        )
        .when_some(error, |root, error| {
            root.child(
                div()
                    .mt(px(4.0))
                    .p(px(9.0))
                    .rounded(px(6.0))
                    .bg(p::error_bg())
                    .text_size(px(11.0))
                    .text_color(p::error_text())
                    .child(error),
            )
        })
        .into_any_element()
}

fn onboarding_footer(
    locale: Locale,
    step: OnboardingStep,
    continue_label: &'static str,
    continue_disabled: bool,
    on_back: OnboardingClick,
    on_skip: OnboardingClick,
    on_continue: OnboardingClick,
) -> AnyElement {
    div()
        .min_h(px(68.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_between()
        .px(px(16.0))
        .py(px(16.0))
        .border_t_1()
        .border_color(p::card_border())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(crate::shell::laid_out(
                    vec!["onboarding.back".into()],
                    onboarding_button(
                        "onboarding-back",
                        locale.text(M::OnboardingBack),
                        false,
                        false,
                        on_back,
                    ),
                ))
                .when(step != OnboardingStep::Workspace, |buttons| {
                    buttons.child(crate::shell::laid_out(
                        vec!["onboarding.skip".into()],
                        onboarding_button(
                            "onboarding-skip",
                            locale.text(M::OnboardingSkip),
                            false,
                            false,
                            on_skip,
                        ),
                    ))
                }),
        )
        .when(step != OnboardingStep::Workspace, |footer| {
            footer.child(crate::shell::laid_out(
                vec!["onboarding.continue".into()],
                onboarding_button(
                    "onboarding-continue",
                    continue_label,
                    true,
                    continue_disabled,
                    on_continue,
                ),
            ))
        })
        .when(step == OnboardingStep::Workspace, |footer| {
            footer.child(
                div()
                    .pr(px(6.0))
                    .text_size(px(12.0))
                    .text_color(p::muted())
                    .child(locale.text(M::OnboardingFinishHint)),
            )
        })
        .into_any_element()
}

fn onboarding_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    disabled: bool,
    on_click: OnboardingClick,
) -> gpui::Stateful<gpui::Div> {
    let layout = ui_core::ButtonLayout::for_size(ui_core::ControlSize::Medium);
    div()
        .id(id)
        .h(px(layout.height))
        .px(px(layout.padding_x))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .border_1()
        .border_color(if primary { p::blue() } else { p::card_border() })
        .bg(if primary { p::blue() } else { p::card_bg() })
        .text_size(px(layout.font_size))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if primary {
            gpui::rgb(0xffffff)
        } else {
            p::text()
        })
        .child(label.into())
        .when(!disabled, |button| {
            button
                .cursor_pointer()
                .hover(|style| {
                    style
                        .opacity(0.9)
                        .bg(if primary { p::blue() } else { p::hover() })
                })
                .on_click(on_click)
        })
        .when(disabled, |button| button.opacity(0.5))
}

pub fn developer_panel(
    locale: Locale,
    complete: bool,
    on_reopen: OnboardingClick,
    on_reset: OnboardingClick,
) -> AnyElement {
    div()
        .rounded(px(crate::settings_view::SETTINGS_CARD_RADIUS))
        .border_1()
        .border_color(p::card_border_alpha(0.35))
        .bg(p::card_bg())
        .child(
            div()
                .px(px(crate::settings_view::SETTINGS_ROW_PADDING_X))
                .py(px(crate::settings_view::SETTINGS_ROW_PADDING_Y))
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(crate::settings_view::SETTINGS_ROW_TITLE_SIZE))
                                .line_height(px(
                                    crate::settings_view::SETTINGS_ROW_TITLE_LINE_HEIGHT,
                                ))
                                .font_weight(FontWeight::MEDIUM)
                                .child(locale.text(M::OnboardingDeveloperTitle)),
                        )
                        .child(
                            div()
                                .text_size(px(crate::settings_view::SETTINGS_DESCRIPTION_SIZE))
                                .line_height(px(
                                    crate::settings_view::SETTINGS_DESCRIPTION_LINE_HEIGHT,
                                ))
                                .text_color(p::muted())
                                .child(if complete {
                                    locale.text(M::OnboardingDeveloperCompleted)
                                } else {
                                    locale.text(M::OnboardingDeveloperIncomplete)
                                }),
                        ),
                )
                .child(onboarding_button(
                    "developer-onboarding-reopen",
                    locale.text(M::OnboardingRunAgain),
                    false,
                    false,
                    on_reopen,
                ))
                .child(onboarding_button(
                    "developer-onboarding-reset",
                    locale.text(M::OnboardingResetAndRun),
                    false,
                    false,
                    on_reset,
                )),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn onboarding_detection_checking_uses_neutral_text_for_agents_and_git() {
        for locale in [Locale::En, Locale::Ja] {
            for fallback in ["OpenAI CLI agent", locale.text(M::OnboardingVersionControl)] {
                let missing = if fallback == "OpenAI CLI agent" {
                    locale.text(M::OnboardingNotInstalled)
                } else {
                    fallback
                };
                let checking =
                    detection_description(locale, &AgentDetection::Checking, fallback, missing);
                assert_eq!(checking, fallback);
                assert!(!checking.contains(locale.text(M::OnboardingNotInstalled)));
                assert_eq!(
                    checking,
                    detection_description(
                        locale,
                        &AgentDetection::Installed(None),
                        fallback,
                        missing
                    )
                );
                assert_eq!(
                    detection_description(locale, &AgentDetection::Missing, fallback, missing),
                    missing
                );
                assert!(detection_description(
                    locale,
                    &AgentDetection::Installed(Some("1.2.3".into())),
                    fallback,
                    missing
                )
                .contains("v1.2.3"));
            }
        }
    }

    #[test]
    fn welcome_is_outside_the_canonical_progress_sequence() {
        assert_eq!(
            STEP_ORDER,
            [
                OnboardingStep::Agent,
                OnboardingStep::Capabilities,
                OnboardingStep::Theme,
                OnboardingStep::Workspace
            ]
        );
        assert_eq!(OnboardingStep::Welcome.progress(), None);
        assert_eq!(OnboardingStep::Welcome.next(), Some(OnboardingStep::Agent));
        assert_eq!(
            OnboardingStep::Agent.previous(),
            Some(OnboardingStep::Welcome)
        );
        assert_eq!(OnboardingStep::Workspace.next(), None);
        for (index, step) in STEP_ORDER.iter().enumerate() {
            assert_eq!(step.progress(), Some((index, STEP_ORDER.len())));
            if let Some(next) = step.next() {
                assert_eq!(next.previous(), Some(*step));
                assert_eq!(STEP_ORDER.get(index + 1), Some(&next));
            }
        }
    }

    #[test]
    fn welcome_counts_the_setup_steps() {
        assert!(welcome_description(Locale::En).ends_with("Four quick steps."));
        assert!(welcome_description(Locale::Ja).ends_with("設定は4ステップです。"));
    }

    #[test]
    fn capability_setup_applies_only_what_is_switched_on() {
        use CapabilityAction::{InstallSkill, RegisterCommand};
        use SkillState::*;
        let all = CapabilitySelection::default();
        assert_eq!(
            all,
            CapabilitySelection {
                command: true,
                skill: true
            }
        );
        assert_eq!(
            capability_actions(all, true, NotInstalled),
            vec![RegisterCommand, InstallSkill]
        );
        let none = CapabilitySelection {
            command: false,
            skill: false,
        };
        assert!(capability_actions(none, true, NotInstalled).is_empty());
        // Nothing that is already done.
        assert!(capability_actions(all, false, Installed).is_empty());
        // An outdated skill is updated, a conflict is never forced past.
        let skill_only = CapabilitySelection {
            command: false,
            skill: true,
        };
        assert_eq!(
            capability_actions(skill_only, false, Outdated),
            vec![InstallSkill]
        );
        assert!(capability_actions(skill_only, false, Conflict).is_empty());
        // Unknown state, or no agent to teach.
        for state in [Unavailable, NoAgent] {
            assert!(capability_actions(skill_only, false, state).is_empty());
        }
    }

    #[test]
    fn reopening_restores_the_default_capability_selection() {
        let mut state = OnboardingState {
            capabilities: CapabilitySelection {
                command: false,
                skill: false,
            },
            capability_setup_pending: true,
            ..OnboardingState::default()
        };
        state.reopen();
        assert_eq!(state.capabilities, CapabilitySelection::default());
        assert!(!state.capability_setup_pending);
    }

    #[test]
    fn fresh_state_opens_once_hydrated_and_never_persists_the_step() {
        let mut state = OnboardingState::default();
        assert_eq!(
            state.hydrate(&serde_json::Map::new()),
            CompletionMigration::None
        );
        assert!(state.open);
        state.step = OnboardingStep::Workspace;
        state.complete();
        state.reopen();
        assert_eq!(state.step, OnboardingStep::Welcome);
    }

    #[test]
    fn legacy_and_versioned_completion_keys_migrate_in_both_directions() {
        let mut legacy = serde_json::Map::new();
        legacy.insert(LEGACY_COMPLETE_KEY.into(), serde_json::Value::Bool(true));
        let mut state = OnboardingState::default();
        assert_eq!(state.hydrate(&legacy), CompletionMigration::WriteCurrent);
        assert!(!state.open);

        let mut current = serde_json::Map::new();
        current.insert(CURRENT_COMPLETE_KEY.into(), serde_json::Value::Bool(true));
        assert_eq!(
            OnboardingState::default().hydrate(&current),
            CompletionMigration::WriteLegacy
        );
        assert!(OnboardingState::is_complete(&current));
    }

    #[test]
    fn keyboard_contract_keeps_tab_free_and_accepts_cmd_or_ctrl_enter() {
        assert_eq!(
            key_action("Escape", false, false, OnboardingStep::Welcome, false),
            Some(OnboardingKeyAction::Complete)
        );
        assert_eq!(
            key_action("Enter", false, true, OnboardingStep::Theme, true),
            Some(OnboardingKeyAction::Continue)
        );
        assert_eq!(
            key_action("Return", true, false, OnboardingStep::Agent, true),
            Some(OnboardingKeyAction::Continue)
        );
        assert_eq!(
            key_action("Enter", true, false, OnboardingStep::Capabilities, true),
            Some(OnboardingKeyAction::Continue)
        );
        assert_eq!(
            key_action("Enter", false, true, OnboardingStep::Agent, false),
            None
        );
        assert_eq!(
            key_action("Enter", false, true, OnboardingStep::Workspace, true),
            None
        );
        assert_eq!(
            key_action("Tab", false, false, OnboardingStep::Agent, true),
            None
        );
    }
}
