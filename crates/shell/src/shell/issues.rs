//! Issues in the window: the assigned issues a new chat suggests above its
//! composer, the issue chips a composer sends as context, the `⌘I` picker,
//! the issues of the `@` popover; and the accounts of Settings › Connections
//! (the issue accounts and the Slack workspaces automations use) with the
//! one dialog that connects them, which the automation dialog also opens.

use super::automations::trigger_icon;
use super::*;
use crate::automations::draft::{
    slack_app_create_url, slack_app_manifest, CredentialFormError, SlackConnectionForm,
};
use crate::automations::intake::TriggerKind;
use crate::automations::store::{slack_connection_line, slack_workspace_name, Connector};
use crate::issues::{
    account_summary, merge_issues, provider_counts, provider_index, provider_name, row_detail,
    same_issue, suggested, AccountForm, IssueAccountStatus, IssueProvider, PickerSections,
    ProjectIssue, ProjectIssuesQuery, SaveIssueAccountRequest, FETCH_LIMIT, PROVIDERS,
};
use backend_protocol::{ProjectId, SaveAutomationSlackConnection};

/// A project's issues are fetched again once they are this old and a
/// surface showing them is drawn.
const STALE_AFTER_MS: u64 = 5 * 60 * 1000;
/// A pause in typing in the picker searches the providers for older issues.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(300);
const PICKER_WIDTH: f32 = 560.0;
const PICKER_ROW_HEIGHT: f32 = 36.0;
const SUGGESTION_ROW_HEIGHT: f32 = 32.0;
const KEY_COLUMN_WIDTH: f32 = 96.0;
const ACCOUNT_DIALOG_WIDTH: f32 = 440.0;

#[derive(Default)]
struct ProjectIssueList {
    issues: Vec<ProjectIssue>,
    loading: bool,
    fetched_at: Option<u64>,
}

pub(super) struct IssuePicker {
    tab_id: TabId,
    project_id: ProjectId,
    input: Entity<TextInput>,
    query: String,
    filter: Option<IssueProvider>,
    active: usize,
    /// Issues a provider search found for the query beyond the listed ones.
    found: Vec<ProjectIssue>,
    search_generation: u64,
}

/// Which credentials the dialog of Settings › Connections asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AccountKind {
    Issue(IssueProvider),
    /// A Slack workspace's Socket Mode tokens, for automations.
    Slack,
}

/// One text field of the dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AccountField {
    LinearKey,
    JiraSite,
    JiraEmail,
    JiraToken,
    SlackAppToken,
    SlackBotToken,
}

impl AccountKind {
    /// The fields in the order the dialog shows them; the first gets focus.
    fn fields(self) -> &'static [AccountField] {
        use AccountField::*;
        match self {
            Self::Issue(IssueProvider::Jira) => &[JiraSite, JiraEmail, JiraToken],
            Self::Issue(_) => &[LinearKey],
            Self::Slack => &[SlackAppToken, SlackBotToken],
        }
    }
}

impl AccountField {
    fn label(self, ja: bool) -> &'static str {
        match (self, ja) {
            (Self::LinearKey, true) => "API キー",
            (Self::LinearKey, false) => "API key",
            (Self::JiraSite, true) => "サイト URL",
            (Self::JiraSite, false) => "Site URL",
            (Self::JiraEmail, true) => "メールアドレス",
            (Self::JiraEmail, false) => "Email",
            (Self::JiraToken, true) => "API トークン",
            (Self::JiraToken, false) => "API token",
            (Self::SlackAppToken, _) => "① App-Level Token",
            (Self::SlackBotToken, _) => "② Bot User OAuth Token",
        }
    }

    /// Where to find the value, under the label.
    fn help(self, ja: bool) -> Option<&'static str> {
        Some(match (self, ja) {
            (Self::SlackAppToken, true) => {
                "Basic Information の App-Level Tokens で connections:write 権限を付けて作成します。"
            }
            (Self::SlackAppToken, false) => {
                "Create one with connections:write under Basic Information › App-Level Tokens."
            }
            (Self::SlackBotToken, true) => {
                "Install App で発行されるトークンです。ワークスペース名の自動検出と、承認後のスレッドへの返信に使います。"
            }
            (Self::SlackBotToken, false) => {
                "Issued under Install App. Finds the workspace name and posts thread replies after approval."
            }
            _ => return None,
        })
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::LinearKey => "lin_api_…",
            Self::JiraSite => "https://example.atlassian.net",
            Self::JiraEmail => "name@example.com",
            Self::JiraToken => "API token",
            Self::SlackAppToken => "xapp-...",
            Self::SlackBotToken => "xoxb-...",
        }
    }

    /// Secrets show as dots while typed.
    fn masked(self) -> bool {
        matches!(
            self,
            Self::LinearKey | Self::JiraToken | Self::SlackAppToken | Self::SlackBotToken
        )
    }
}

pub(super) struct AccountDialog {
    kind: AccountKind,
    /// The automation dialog (by its generation) whose Slack trigger takes
    /// the workspace once it is connected. Such a dialog shows above it.
    picks_for: Option<u64>,
    inputs: Vec<(AccountField, Entity<TextInput>)>,
    attempted: bool,
    saving: bool,
    error: Option<String>,
}

impl AccountDialog {
    fn value(&self, field: AccountField, cx: &App) -> String {
        self.inputs
            .iter()
            .find(|(each, _)| *each == field)
            .map(|(_, input)| input.read(cx).content().to_owned())
            .unwrap_or_default()
    }

    fn issue_form(&self, provider: IssueProvider, cx: &App) -> AccountForm {
        let token = if provider == IssueProvider::Jira {
            AccountField::JiraToken
        } else {
            AccountField::LinearKey
        };
        AccountForm {
            token: self.value(token, cx),
            site_url: self.value(AccountField::JiraSite, cx),
            email: self.value(AccountField::JiraEmail, cx),
        }
    }

    fn slack_form(&self, cx: &App) -> SlackConnectionForm {
        SlackConnectionForm {
            app_token: self.value(AccountField::SlackAppToken, cx),
            bot_token: self.value(AccountField::SlackBotToken, cx),
        }
    }

    /// What is wrong with the form as typed, in the user's words.
    fn problems(&self, locale: Locale, cx: &App) -> Vec<&'static str> {
        match self.kind {
            AccountKind::Issue(provider) => self
                .issue_form(provider, cx)
                .request(provider)
                .err()
                .unwrap_or_default()
                .into_iter()
                .map(|error| error.text(locale))
                .collect(),
            AccountKind::Slack => self
                .slack_form(cx)
                .request()
                .err()
                .unwrap_or_default()
                .into_iter()
                .map(|error: CredentialFormError| error.text(locale))
                .collect(),
        }
    }
}

/// A dialog's request, checked and ready to send.
enum AccountSave {
    Issue(IssueProvider, SaveIssueAccountRequest),
    Slack(SaveAutomationSlackConnection),
}

/// What a save answered with.
enum AccountSaved {
    Issue(IssueProvider, IssueAccountStatus),
    Slack(backend_protocol::AutomationSlackConnection),
}

#[derive(Default)]
pub(super) struct IssuesUi {
    lists: HashMap<ProjectId, ProjectIssueList>,
    /// Projects a draw found stale, whose fetch is about to start.
    scheduled: RefCell<HashSet<ProjectId>>,
    /// The issues each composer will send as context.
    attached: HashMap<TabId, Vec<ProjectIssue>>,
    picker: Option<IssuePicker>,
    accounts: [Option<IssueAccountStatus>; 3],
    account_busy: [bool; 3],
    account_errors: [Option<String>; 3],
    accounts_scheduled: Cell<bool>,
    accounts_loaded: bool,
    dialog: Option<AccountDialog>,
}

impl IssuesUi {
    pub(super) fn picker_open(&self) -> bool {
        self.picker.is_some()
    }

    pub(super) fn dialog_open(&self) -> bool {
        self.dialog.is_some()
    }
}

impl ChroShell {
    // -- Project issues -------------------------------------------------------

    fn issue_project(&self, tab_id: TabId, cx: &App) -> Option<ProjectId> {
        self.composer_project_context(tab_id, cx).0
    }

    fn project_issues(&self, project_id: ProjectId) -> &[ProjectIssue] {
        self.issues
            .lists
            .get(&project_id)
            .map_or(&[], |list| list.issues.as_slice())
    }

    fn project_issues_stale(&self, project_id: ProjectId) -> bool {
        self.issues.lists.get(&project_id).is_none_or(|list| {
            !list.loading
                && list
                    .fetched_at
                    .is_none_or(|at| self.now_millis().saturating_sub(at) > STALE_AFTER_MS)
        })
    }

    /// From a draw: fetch the project's issues after it when they are stale.
    fn schedule_project_issues(&self, project_id: ProjectId, cx: &mut Context<Self>) {
        if !self.project_issues_stale(project_id)
            || !self.issues.scheduled.borrow_mut().insert(project_id)
        {
            return;
        }
        let shell = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.issues.scheduled.borrow_mut().remove(&project_id);
                shell.ensure_project_issues(project_id, cx);
            });
        });
    }

    pub(super) fn ensure_project_issues(&mut self, project_id: ProjectId, cx: &mut Context<Self>) {
        if self.project_issues_stale(project_id) {
            self.fetch_project_issues(project_id, cx);
        }
    }

    fn fetch_project_issues(&mut self, project_id: ProjectId, cx: &mut Context<Self>) {
        let Some(backend) = self.backend() else {
            return;
        };
        self.issues.lists.entry(project_id).or_default().loading = true;
        let query = ProjectIssuesQuery {
            limit: Some(FETCH_LIMIT),
            ..Default::default()
        };
        cx.spawn(async move |shell, cx| {
            let result = backend.project_issues(project_id, &query).await;
            let _ = shell.update(cx, |shell, cx| {
                let now = shell.now_millis();
                let issues = match result {
                    Ok(response) => {
                        for status in response.providers {
                            let index = provider_index(status.provider);
                            shell.issues.accounts[index] = Some(status);
                        }
                        Some(response.issues)
                    }
                    Err(error) => {
                        tracing::warn!(target: "issues", error = %format!("{error:#}"), "issue list failed");
                        None
                    }
                };
                let list = shell.issues.lists.entry(project_id).or_default();
                list.loading = false;
                list.fetched_at = Some(now);
                if let Some(issues) = issues {
                    list.issues = issues;
                }
                shell.clamp_issue_picker();
                cx.notify();
            });
        })
        .detach();
    }

    /// Forget every project's issues: an account changed.
    fn forget_project_issues(&mut self, cx: &mut Context<Self>) {
        self.issues.lists.clear();
        if let Some(project_id) = self.issues.picker.as_ref().map(|picker| picker.project_id) {
            self.fetch_project_issues(project_id, cx);
        }
    }

    // -- Composer chips -------------------------------------------------------

    pub(super) fn attached_issues(&self, tab_id: TabId) -> &[ProjectIssue] {
        self.issues
            .attached
            .get(&tab_id)
            .map_or(&[], |issues| issues.as_slice())
    }

    pub(super) fn attach_issue(
        &mut self,
        tab_id: TabId,
        issue: ProjectIssue,
        cx: &mut Context<Self>,
    ) {
        let attached = self.issues.attached.entry(tab_id).or_default();
        if !attached.iter().any(|known| same_issue(known, &issue)) {
            attached.push(issue);
        }
        cx.notify();
    }

    fn detach_issue(&mut self, tab_id: TabId, index: usize, cx: &mut Context<Self>) {
        if let Some(attached) = self.issues.attached.get_mut(&tab_id) {
            if index < attached.len() {
                attached.remove(index);
            }
            if attached.is_empty() {
                self.issues.attached.remove(&tab_id);
            }
        }
        cx.notify();
    }

    /// The issues a sent prompt took with it leave the composer.
    pub(super) fn clear_attached_issues(&mut self, tab_id: TabId) {
        self.issues.attached.remove(&tab_id);
    }

    fn focus_composer(&self, tab_id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(composer) = self.composers.get(&tab_id) {
            composer.read(cx).focus_handle().focus(window, cx);
        }
    }

    // -- Picker -------------------------------------------------------------

    /// `⌘I`: the issues of the active composer's project.
    pub(super) fn open_issue_picker_for_active_tab(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_id) = self
            .active_surface_tab()
            .map(|tab| tab.id)
            .filter(|tab_id| self.composers.contains_key(tab_id))
        else {
            return;
        };
        self.open_issue_picker(tab_id, window, cx);
    }

    pub(super) fn open_issue_picker(
        &mut self,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project_id) = self.issue_project(tab_id, cx) else {
            return;
        };
        let placeholder = if self.locale() == Locale::Ja {
            "課題を検索（番号・タイトル）"
        } else {
            "Search issues by number or title"
        };
        let input = crate::input_chrome::build_text_input(cx, placeholder);
        let change_target = cx.weak_entity();
        let submit_target = cx.weak_entity();
        input.update(cx, |input, _cx| {
            input.set_on_change(move |query, _window, cx| {
                let query = query.to_string();
                let _ = change_target.update(cx, |shell, cx| {
                    shell.issue_picker_query_changed(query, cx);
                });
            });
            input.set_on_submit(move |_query, window, cx| {
                let _ = submit_target.update(cx, |shell, cx| {
                    shell.choose_issue_picker_row(None, false, window, cx);
                });
            });
        });
        input.read(cx).focus_handle().focus(window, cx);
        self.composer_popovers.remove(&tab_id);
        self.issues.picker = Some(IssuePicker {
            tab_id,
            project_id,
            input,
            query: String::new(),
            filter: None,
            active: 0,
            found: Vec::new(),
            search_generation: 0,
        });
        self.fetch_project_issues(project_id, cx);
        cx.notify();
    }

    pub(super) fn close_issue_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = self.issues.picker.take() {
            self.focus_composer(picker.tab_id, window, cx);
            cx.notify();
        }
    }

    /// The picker's issues: the project's list with what a search found.
    fn picker_issues(&self, picker: &IssuePicker) -> Vec<ProjectIssue> {
        let mut issues = self.project_issues(picker.project_id).to_vec();
        merge_issues(&mut issues, picker.found.clone());
        issues
    }

    fn issue_picker_query_changed(&mut self, query: String, cx: &mut Context<Self>) {
        let Some(picker) = self.issues.picker.as_mut() else {
            return;
        };
        picker.query = query.clone();
        picker.active = 0;
        picker.found.clear();
        picker.search_generation = picker.search_generation.wrapping_add(1);
        let generation = picker.search_generation;
        let project_id = picker.project_id;
        cx.notify();
        if query.trim().is_empty() {
            return;
        }
        let Some(backend) = self.backend() else {
            return;
        };
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let current = shell
                .read_with(cx, |shell, _| {
                    shell
                        .issues
                        .picker
                        .as_ref()
                        .is_some_and(|picker| picker.search_generation == generation)
                })
                .unwrap_or(false);
            if !current {
                return;
            }
            let request = ProjectIssuesQuery {
                q: Some(query),
                limit: Some(FETCH_LIMIT),
                ..Default::default()
            };
            let result = backend.project_issues(project_id, &request).await;
            let _ = shell.update(cx, |shell, cx| {
                let Some(picker) = shell
                    .issues
                    .picker
                    .as_mut()
                    .filter(|picker| picker.search_generation == generation)
                else {
                    return;
                };
                match result {
                    Ok(response) => picker.found = response.issues,
                    Err(error) => {
                        tracing::warn!(target: "issues", error = %format!("{error:#}"), "issue search failed");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_issue_picker_filter(&mut self, filter: Option<IssueProvider>, cx: &mut Context<Self>) {
        if let Some(picker) = self.issues.picker.as_mut() {
            picker.filter = filter;
            picker.active = 0;
            cx.notify();
        }
    }

    fn issue_picker_row_count(&self) -> usize {
        self.issues.picker.as_ref().map_or(0, |picker| {
            let issues = self.picker_issues(picker);
            PickerSections::new(&issues, picker.filter, &picker.query).len()
        })
    }

    fn clamp_issue_picker(&mut self) {
        let count = self.issue_picker_row_count();
        if let Some(picker) = self.issues.picker.as_mut() {
            picker.active = picker.active.min(count.saturating_sub(1));
        }
    }

    /// Puts the chosen issue on the picker's composer as a chip; with
    /// `start` the composer is sent at once.
    fn choose_issue_picker_row(
        &mut self,
        index: Option<usize>,
        start: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self.issues.picker.as_ref() else {
            return;
        };
        let issues = self.picker_issues(picker);
        let sections = PickerSections::new(&issues, picker.filter, &picker.query);
        let Some(issue) = sections.get(index.unwrap_or(picker.active)).cloned() else {
            return;
        };
        let tab_id = picker.tab_id;
        self.issues.picker = None;
        self.attach_issue(tab_id, issue, cx);
        self.focus_composer(tab_id, window, cx);
        if start {
            let text = self
                .composers
                .get(&tab_id)
                .map(|composer| composer.read(cx).content().to_string())
                .unwrap_or_default();
            self.submit_tab_composer(tab_id, text, cx);
        }
        cx.notify();
    }

    /// Keys while the picker is open. Enter reaches its field as a submit.
    pub(super) fn handle_issue_picker_key(
        &mut self,
        key: &str,
        secondary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.issues.picker.is_none() {
            return false;
        }
        match key {
            "escape" => self.close_issue_picker(window, cx),
            "up" | "arrowup" | "down" | "arrowdown" => {
                let count = self.issue_picker_row_count();
                if let Some(picker) = self.issues.picker.as_mut() {
                    picker.active = if key.ends_with("up") {
                        picker.active.saturating_sub(1)
                    } else {
                        (picker.active + 1).min(count.saturating_sub(1))
                    };
                }
                cx.notify();
            }
            "enter" | "return" if secondary => self.choose_issue_picker_row(None, true, window, cx),
            _ => return false,
        }
        true
    }

    // -- @ popover --------------------------------------------------------------

    /// The project's issues matching an `@` query, at most `limit`.
    pub(super) fn issue_mentions(
        &self,
        tab_id: TabId,
        query: &str,
        limit: usize,
        cx: &App,
    ) -> Vec<ProjectIssue> {
        let Some(project_id) = self.issue_project(tab_id, cx) else {
            return Vec::new();
        };
        let issues = self.project_issues(project_id);
        PickerSections::new(issues, None, query)
            .rows()
            .take(limit)
            .cloned()
            .collect()
    }

    /// Whether the `@` popover offers the issues category.
    pub(super) fn has_issue_mentions(&self, tab_id: TabId, cx: &App) -> bool {
        self.issue_project(tab_id, cx)
            .is_some_and(|project_id| !self.project_issues(project_id).is_empty())
    }

    /// An `@` popover opened: the project's issues should be at hand.
    pub(super) fn prepare_issue_mentions(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        if let Some(project_id) = self.issue_project(tab_id, cx) {
            self.ensure_project_issues(project_id, cx);
        }
    }

    pub(super) fn issue_mention_row(
        &self,
        row: gpui::Stateful<Div>,
        issue: &ProjectIssue,
    ) -> AnyElement {
        row.child(provider_mark(issue.provider, 14.0))
            .child(
                div()
                    .flex_none()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(issue.display_key.clone()),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(issue.title.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.0))
                    .text_color(p::muted())
                    .child(provider_name(issue.provider)),
            )
            .into_any_element()
    }

    // -- Accounts -------------------------------------------------------------

    fn schedule_issue_accounts(&self, cx: &mut Context<Self>) {
        if self.issues.accounts_loaded || self.issues.accounts_scheduled.replace(true) {
            return;
        }
        let shell = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.issues.accounts_loaded = true;
                for provider in PROVIDERS {
                    shell.recheck_issue_account(provider, cx);
                }
            });
        });
    }

    fn recheck_issue_account(&mut self, provider: IssueProvider, cx: &mut Context<Self>) {
        let Some(backend) = self.backend() else {
            self.issues.accounts_loaded = false;
            self.issues.accounts_scheduled.set(false);
            return;
        };
        let index = provider_index(provider);
        self.issues.account_busy[index] = true;
        self.issues.account_errors[index] = None;
        cx.notify();
        cx.spawn(async move |shell, cx| {
            let result = backend.issue_account(provider).await;
            let _ = shell.update(cx, |shell, cx| {
                shell.issues.account_busy[index] = false;
                match result {
                    Ok(status) => {
                        let changed = shell.issues.accounts[index]
                            .as_ref()
                            .is_some_and(|known| known.connected != status.connected);
                        shell.issues.accounts[index] = Some(status);
                        if changed {
                            shell.forget_project_issues(cx);
                        }
                    }
                    Err(error) => {
                        shell.issues.account_errors[index] = Some(format!("{error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn disconnect_issue_account(&mut self, provider: IssueProvider, cx: &mut Context<Self>) {
        let Some(backend) = self.backend() else {
            return;
        };
        let index = provider_index(provider);
        self.issues.account_busy[index] = true;
        self.issues.account_errors[index] = None;
        cx.notify();
        cx.spawn(async move |shell, cx| {
            let result = backend.disconnect_issue_account(provider).await;
            let _ = shell.update(cx, |shell, cx| {
                shell.issues.account_busy[index] = false;
                match result {
                    Ok(status) => {
                        shell.issues.accounts[index] = Some(status);
                        shell.forget_project_issues(cx);
                    }
                    Err(error) => {
                        shell.issues.account_errors[index] = Some(format!("{error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_account_dialog(
        &mut self,
        kind: AccountKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_account_dialog_for(kind, None, window, cx);
    }

    /// The dialog, opened for the automation dialog of `picks_for` when
    /// that one asks to connect a workspace.
    pub(super) fn open_account_dialog_for(
        &mut self,
        kind: AccountKind,
        picks_for: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inputs = kind
            .fields()
            .iter()
            .map(|&field| {
                let input = crate::input_chrome::build_text_input(cx, field.placeholder());
                input.update(cx, |input, _cx| input.set_masked(field.masked()));
                (field, input)
            })
            .collect::<Vec<_>>();
        if let Some((_, first)) = inputs.first() {
            first.read(cx).focus_handle().focus(window, cx);
        }
        self.issues.dialog = Some(AccountDialog {
            kind,
            picks_for,
            inputs,
            attempted: false,
            saving: false,
            error: None,
        });
        cx.notify();
    }

    pub(super) fn close_account_dialog(&mut self, cx: &mut Context<Self>) {
        self.issues.dialog = None;
        cx.notify();
    }

    /// A workspace the dialog connected: listed at once from the save's
    /// answer and refetched, and taken by the automation dialog that asked.
    pub(super) fn slack_connected(
        &mut self,
        connection: backend_protocol::AutomationSlackConnection,
        picks_for: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let name = slack_workspace_name(&connection).to_owned();
        let workspace = connection.workspace.clone();
        self.automations.connectors.record_slack(connection);
        self.refresh_automation_connectors(cx);
        if let Some(generation) = picks_for {
            self.pick_automation_slack_workspace(generation, workspace, cx);
        }
        let title = if self.locale() == Locale::Ja {
            format!("Slack ワークスペース「{name}」を接続しました")
        } else {
            format!("Connected the Slack workspace {name}")
        };
        self.show_toast(title, false, cx);
    }

    /// Slack's create-an-app page, filled in with the app's manifest.
    fn open_slack_app_setup(&mut self, cx: &mut Context<Self>) {
        self.open_external_url(&slack_app_create_url(), cx);
    }

    fn copy_slack_app_manifest(&mut self, cx: &mut Context<Self>) {
        let manifest = serde_json::to_string_pretty(&slack_app_manifest())
            .expect("the manifest is plain JSON");
        cx.write_to_clipboard(ClipboardItem::new_string(manifest));
        let copied = if self.locale() == Locale::Ja {
            "マニフェストをコピーしました"
        } else {
            "Copied the app manifest"
        };
        self.show_toast(copied.into(), false, cx);
    }

    fn submit_account_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.issues.dialog.as_mut() else {
            return;
        };
        if dialog.saving {
            return;
        }
        dialog.attempted = true;
        let kind = dialog.kind;
        let picks_for = dialog.picks_for;
        let save = match kind {
            AccountKind::Issue(provider) => dialog
                .issue_form(provider, cx)
                .request(provider)
                .ok()
                .map(|request| AccountSave::Issue(provider, request)),
            AccountKind::Slack => dialog.slack_form(cx).request().ok().map(AccountSave::Slack),
        };
        let (Some(save), Some(backend)) = (save, self.backend()) else {
            cx.notify();
            return;
        };
        if let Some(dialog) = self.issues.dialog.as_mut() {
            dialog.saving = true;
            dialog.error = None;
        }
        cx.notify();
        cx.spawn(async move |shell, cx| {
            use crate::automations::client;
            let result = match save {
                AccountSave::Issue(provider, request) => backend
                    .save_issue_account(provider, &request)
                    .await
                    .map(|status| AccountSaved::Issue(provider, status)),
                AccountSave::Slack(request) => client::save_slack_connection(backend, request)
                    .await
                    .map(AccountSaved::Slack),
            };
            let _ = shell.update(cx, |shell, cx| {
                match result {
                    Ok(saved) => {
                        match saved {
                            AccountSaved::Issue(provider, status) => {
                                shell.issues.accounts[provider_index(provider)] = Some(status);
                                shell.forget_project_issues(cx);
                            }
                            AccountSaved::Slack(connection) => {
                                shell.slack_connected(connection, picks_for, cx);
                            }
                        }
                        if shell
                            .issues
                            .dialog
                            .as_ref()
                            .is_some_and(|dialog| dialog.kind == kind)
                        {
                            shell.issues.dialog = None;
                        }
                    }
                    Err(error) => {
                        tracing::warn!(target: "issues", error = %format!("{error:#}"), ?kind, "account save failed");
                        let ja = shell.locale() == Locale::Ja;
                        if let Some(dialog) = shell
                            .issues
                            .dialog
                            .as_mut()
                            .filter(|dialog| dialog.kind == kind)
                        {
                            dialog.saving = false;
                            dialog.error = Some(
                                match (kind, ja) {
                                    (AccountKind::Issue(_), true) => {
                                        "接続できませんでした。キーとサイト URL を確認してください。"
                                    }
                                    (AccountKind::Issue(_), false) => {
                                        "Could not connect. Check the key and the site."
                                    }
                                    (AccountKind::Slack, true) => {
                                        "接続できませんでした。2 つのトークンが同じ Slack アプリのものか確認してください。"
                                    }
                                    (AccountKind::Slack, false) => {
                                        "Could not connect. Check that both tokens belong to the same Slack app."
                                    }
                                }
                                .into(),
                            );
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // -- Rendering: new chat -------------------------------------------------

    /// Above an empty new chat's composer: the issues assigned to the
    /// signed-in accounts. Nothing when none is connected or assigned.
    pub(super) fn issue_suggestions(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let project_id = self.issue_project(tab_id, cx)?;
        self.schedule_project_issues(project_id, cx);
        let issues = self.project_issues(project_id);
        let rows = suggested(issues);
        if rows.is_empty() {
            return None;
        }
        let ja = self.locale() == Locale::Ja;
        let now = self.utc_now();
        let locale = self.locale();
        let header = div()
            .h(px(24.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(12.0))
            .text_color(p::muted())
            .child(if ja {
                "自分に割り当てられた課題"
            } else {
                "Assigned to you"
            })
            .child(
                div()
                    .id(SharedString::from(format!(
                        "issue-suggestions-all-{tab_id}"
                    )))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(4.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .hover(|style| style.text_color(p::text()))
                    .on_click(cx.listener(move |shell, event: &ClickEvent, window, cx| {
                        if event.standard_click() {
                            cx.stop_propagation();
                            shell.open_issue_picker(tab_id, window, cx);
                        }
                    }))
                    .child(if ja {
                        "すべての課題"
                    } else {
                        "All issues"
                    })
                    .child(keycap(secondary_shortcut("I"))),
            );
        let rows = rows
            .into_iter()
            .enumerate()
            .map(|(index, issue)| {
                let picked = issue.clone();
                div()
                    .id(SharedString::from(format!(
                        "issue-suggestion-{tab_id}-{index}"
                    )))
                    .h(px(SUGGESTION_ROW_HEIGHT))
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(p::hover()))
                    .on_click(cx.listener(move |shell, event: &ClickEvent, window, cx| {
                        if event.standard_click() {
                            cx.stop_propagation();
                            shell.attach_issue(tab_id, picked.clone(), cx);
                            shell.focus_composer(tab_id, window, cx);
                        }
                    }))
                    .child(provider_mark(issue.provider, 15.0))
                    .child(issue_key(issue, KEY_COLUMN_WIDTH, 13.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(13.5))
                            .text_color(p::text())
                            .child(issue.title.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.0))
                            .text_color(p::quiet_text())
                            .child(row_detail(issue, now, locale)),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        Some(
            div()
                .w_full()
                .mb(px(8.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(header)
                .children(rows)
                .into_any_element(),
        )
    }

    /// The issue chips at the top of a composer; `×` takes one off.
    pub(super) fn issue_chips(&self, tab_id: TabId, cx: &mut Context<Self>) -> Option<AnyElement> {
        let attached = self.attached_issues(tab_id);
        if attached.is_empty() {
            return None;
        }
        let remove_label = if self.locale() == Locale::Ja {
            "課題を外す"
        } else {
            "Remove issue"
        };
        Some(
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.0))
                .children(attached.iter().enumerate().map(|(index, issue)| {
                    div()
                        .max_w(px(520.0))
                        .h(px(26.0))
                        .pl(px(8.0))
                        .pr(px(4.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(p::card_border())
                        .bg(p::workspace_bg())
                        .text_size(px(12.5))
                        .child(provider_mark(issue.provider, 13.0))
                        .child(
                            div()
                                .flex_none()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(p::text())
                                .child(issue.display_key.clone()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(p::muted())
                                .child(issue.title.clone()),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "issue-chip-remove-{tab_id}-{index}"
                                )))
                                .size(px(18.0))
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .hover(|style| style.bg(p::hover()))
                                .tooltip_text(cx, remove_label, ui_core::MOTION.tooltip_dense_delay)
                                .on_click(cx.listener(
                                    move |shell, event: &ClickEvent, _window, cx| {
                                        if event.standard_click() {
                                            cx.stop_propagation();
                                            shell.detach_issue(tab_id, index, cx);
                                        }
                                    },
                                ))
                                .child(icon("x", 12.0, p::muted())),
                        )
                        .into_any_element()
                }))
                .into_any_element(),
        )
    }

    // -- Rendering: picker ----------------------------------------------------

    pub(super) fn issue_picker(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(picker) = self.issues.picker.as_ref() else {
            return div().into_any_element();
        };
        let ja = self.locale() == Locale::Ja;
        let locale = self.locale();
        let now = self.utc_now();
        let issues = self.picker_issues(picker);
        let loading = self
            .issues
            .lists
            .get(&picker.project_id)
            .is_none_or(|list| list.loading && list.issues.is_empty());
        let sections = PickerSections::new(&issues, picker.filter, &picker.query);
        let chips = provider_counts(&issues, &picker.query)
            .into_iter()
            .map(|(provider, count)| {
                let selected = picker.filter == provider;
                div()
                    .id(SharedString::from(format!(
                        "issue-picker-filter-{}",
                        provider.map_or("all", provider_name)
                    )))
                    .h(px(28.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .rounded(px(14.0))
                    .border_1()
                    .border_color(if selected {
                        p::card_border()
                    } else {
                        p::card_bg()
                    })
                    .when(selected, |chip| chip.bg(p::workspace_bg()).shadow_sm())
                    .text_size(px(13.0))
                    .text_color(if selected { p::text() } else { p::muted() })
                    .cursor_pointer()
                    .hover(|style| style.text_color(p::text()))
                    .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                        shell.set_issue_picker_filter(provider, cx);
                    }))
                    .when_some(provider, |chip, provider| {
                        chip.child(provider_mark(provider, 13.0))
                    })
                    .child(match provider {
                        None if ja => "すべて",
                        None => "All",
                        Some(provider) => provider_name(provider),
                    })
                    .child(div().text_color(p::quiet_text()).child(count.to_string()))
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let section_title = |title: &'static str| {
            div()
                .px(px(14.0))
                .pt(px(10.0))
                .pb(px(4.0))
                .text_size(px(12.0))
                .text_color(p::muted())
                .child(title)
                .into_any_element()
        };
        let row = |index: usize, issue: &ProjectIssue, cx: &mut Context<Self>| {
            let active = index == picker.active;
            div()
                .id(SharedString::from(format!("issue-picker-row-{index}")))
                .h(px(PICKER_ROW_HEIGHT))
                .mx(px(6.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .rounded(px(7.0))
                .cursor_pointer()
                .when(active, |row| row.bg(p::hover()))
                .on_mouse_move(cx.surface_listener(
                    move |shell, _event: &MouseMoveEvent, _window, cx| {
                        if let Some(picker) = shell.issues.picker.as_mut() {
                            if picker.active != index {
                                picker.active = index;
                                cx.notify();
                            }
                        }
                    },
                ))
                .on_click(
                    cx.surface_listener(move |shell, _event: &ClickEvent, window, cx| {
                        shell.choose_issue_picker_row(Some(index), false, window, cx);
                    }),
                )
                .child(provider_mark(issue.provider, 15.0))
                .child(issue_key(issue, KEY_COLUMN_WIDTH + 14.0, 13.5))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(13.5))
                        .text_color(p::text())
                        .child(issue.title.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.0))
                        .text_color(p::quiet_text())
                        .child(row_detail(issue, now, locale)),
                )
                .into_any_element()
        };
        let mut rows = Vec::new();
        let mut index = 0;
        if !sections.assigned.is_empty() {
            rows.push(section_title(if ja {
                "自分の担当"
            } else {
                "Assigned to you"
            }));
            for issue in &sections.assigned {
                rows.push(row(index, issue, cx));
                index += 1;
            }
        }
        if !sections.recent.is_empty() {
            rows.push(section_title(if ja {
                "最近更新された課題"
            } else {
                "Recently updated"
            }));
            for issue in &sections.recent {
                rows.push(row(index, issue, cx));
                index += 1;
            }
        }
        if rows.is_empty() {
            let message = match (loading, issues.is_empty(), ja) {
                (true, _, true) => "課題を読み込んでいます…",
                (true, _, false) => "Loading issues…",
                (false, true, true) => "接続済みのアカウントに課題はありません。「設定」の「接続」で GitHub、Linear、Jira と連携できます。",
                (false, true, false) => "No issues from connected accounts. Connect GitHub, Linear or Jira in Settings › Connections.",
                (false, false, true) => "一致する課題がありません。",
                (false, false, false) => "No matching issues.",
            };
            rows.push(
                div()
                    .px(px(16.0))
                    .py(px(28.0))
                    .flex()
                    .justify_center()
                    .gap(px(6.0))
                    .text_size(px(12.5))
                    .text_color(p::muted())
                    .when(loading, |hint| {
                        hint.child(crate::icons::spinner(12.0, p::muted()))
                    })
                    .child(message)
                    .into_any_element(),
            );
        }
        let footer_action = |keys: String, label: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(keycap(keys))
                .child(label)
        };
        let dialog = div()
            .id("issue-picker")
            .w(px(PICKER_WIDTH))
            .max_w_full()
            .max_h(relative(0.8))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(12.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .shadow_lg()
            .on_click(|_event, _window, cx| cx.stop_propagation())
            .child(
                search_header(&picker.input, cx)
                    .h(px(48.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(14.0))
                    .border_b_1()
                    .border_color(p::card_border())
                    .child(icon("search", 16.0, p::muted()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(14.0))
                            .child(AnyView::from(picker.input.clone())),
                    )
                    .child(keycap("esc".into())),
            )
            .child(
                div()
                    .flex_none()
                    .px(px(10.0))
                    .pt(px(10.0))
                    .flex()
                    .flex_wrap()
                    .gap(px(4.0))
                    .children(chips),
            )
            .child(
                div()
                    .id("issue-picker-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(px(6.0))
                    .children(rows),
            )
            .child(
                div()
                    .h(px(36.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(16.0))
                    .px(px(14.0))
                    .border_t_1()
                    .border_color(p::card_border())
                    .text_size(px(11.5))
                    .text_color(p::muted())
                    .child(footer_action("↑↓".into(), if ja { "移動" } else { "Move" }))
                    .child(footer_action(
                        "⏎".into(),
                        if ja {
                            "入力欄に追加"
                        } else {
                            "Add to composer"
                        },
                    ))
                    .child(footer_action(
                        secondary_shortcut("⏎"),
                        if ja { "今すぐ開始" } else { "Start now" },
                    )),
            );
        let top = f32::from(window.viewport_size().height) * 0.10;
        div()
            .id("issue-picker-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_start()
            .justify_center()
            .px(px(16.0))
            .pt(px(top))
            .backdrop_motion(p::command_palette_backdrop())
            .on_click(cx.surface_listener(|shell, _event, window, cx| {
                shell.close_issue_picker(window, cx);
            }))
            .child(self.laid_out_for(
                vec!["overlay.issue-picker".into()],
                dialog.palette_content_motion(),
            ))
            .into_any_element()
    }

    // -- Rendering: Settings › Connections ---------------------------------

    /// The accounts: GitHub through `gh`, the Slack workspaces automations
    /// listen to over Socket Mode, Linear and Jira. Keys and tokens are kept
    /// in the keychain.
    pub(super) fn accounts_section(&self, cx: &mut Context<Self>) -> AnyElement {
        self.schedule_issue_accounts(cx);
        self.ensure_automation_connectors(cx);
        let ja = self.locale() == Locale::Ja;
        let mut rows = Vec::new();
        for provider in PROVIDERS {
            rows.push(self.issue_account_row(provider, cx));
            if provider == IssueProvider::Github {
                rows.extend(self.slack_rows(cx));
            }
        }
        connections_section(
            if ja { "アカウント" } else { "Accounts" },
            if ja {
                "課題を取得するアカウントと、自動実行の開始や承認後の返信に使う Slack を設定します。キーとトークンはこの Mac のキーチェーンに保存されます。"
            } else {
                "Issue tracker accounts, and the Slack workspaces used as automation triggers and for replies after approval. Keys and tokens are stored in this Mac's keychain."
            },
            Some(outline_button(
                "slack-connection-add",
                Some("plus"),
                if ja { "追加" } else { "Add" },
                None,
                cx.surface_listener(|shell, _event, window, cx| {
                    shell.open_account_dialog(AccountKind::Slack, window, cx)
                }),
            )),
            rows,
            None,
            None,
        )
    }

    fn issue_account_row(&self, provider: IssueProvider, cx: &mut Context<Self>) -> AccountRow {
        let ja = self.locale() == Locale::Ja;
        let index = provider_index(provider);
        let status = self.issues.accounts[index].as_ref();
        let summary = account_summary(provider, status, self.locale());
        let busy = self.issues.account_busy[index];
        let action = match (provider, summary.connected) {
            (IssueProvider::Github, _) => native_button(
                "issue-account-github-recheck",
                if ja { "再確認" } else { "Check again" },
                false,
                busy,
                ui_core::ButtonVariant::Outline,
                cx.surface_listener(|shell, _event, _window, cx| {
                    shell.recheck_issue_account(IssueProvider::Github, cx)
                }),
            ),
            (_, true) => native_button(
                match provider {
                    IssueProvider::Linear => "issue-account-linear-disconnect",
                    _ => "issue-account-jira-disconnect",
                },
                if ja { "解除" } else { "Disconnect" },
                false,
                busy,
                ui_core::ButtonVariant::Outline,
                cx.surface_listener(move |shell, _event, _window, cx| {
                    shell.disconnect_issue_account(provider, cx)
                }),
            ),
            (_, false) => native_button(
                match provider {
                    IssueProvider::Linear => "issue-account-linear-connect",
                    _ => "issue-account-jira-connect",
                },
                if ja { "接続" } else { "Connect" },
                false,
                busy || status.is_none(),
                ui_core::ButtonVariant::Outline,
                cx.surface_listener(move |shell, _event, window, cx| {
                    shell.open_account_dialog(AccountKind::Issue(provider), window, cx)
                }),
            ),
        };
        AccountRow {
            mark: provider_mark(provider, 17.0),
            title: provider_name(provider).into(),
            line: summary.line.into(),
            connected: summary.connected,
            busy,
            error: self.issues.account_errors[index].clone(),
            action,
        }
    }

    /// One row per saved workspace, or one that offers to connect.
    fn slack_rows(&self, cx: &mut Context<Self>) -> Vec<AccountRow> {
        let ja = self.locale() == Locale::Ja;
        let locale = self.locale();
        let now = self.utc_now();
        let connectors = &self.automations.connectors;
        let error = connectors.slack_error().map(|_| {
            if ja {
                "接続済みの Slack ワークスペースを取得できませんでした。"
            } else {
                "Could not load the Slack workspaces."
            }
            .to_owned()
        });
        if !connectors.loaded() || connectors.slack().is_empty() {
            let loading = !connectors.loaded();
            return vec![AccountRow {
                mark: trigger_icon(TriggerKind::Slack, 17.0),
                title: "Slack".into(),
                line: match (loading, ja) {
                    (true, true) => "確認中…",
                    (true, false) => "Checking…",
                    (false, true) => "未接続 · Socket Mode では公開 URL は不要です",
                    (false, false) => "Not connected · Socket Mode needs no public URL",
                }
                .into(),
                connected: false,
                busy: loading,
                error,
                action: native_button(
                    "slack-connection-connect",
                    if ja { "接続" } else { "Connect" },
                    false,
                    loading,
                    ui_core::ButtonVariant::Outline,
                    cx.surface_listener(|shell, _event, window, cx| {
                        shell.open_account_dialog(AccountKind::Slack, window, cx)
                    }),
                ),
            }];
        }
        connectors
            .slack()
            .iter()
            .enumerate()
            .map(|(index, connection)| {
                let connector = Connector::SlackWorkspace(connection.workspace.clone());
                let removing = connectors.removing(&connector);
                AccountRow {
                    mark: trigger_icon(TriggerKind::Slack, 17.0),
                    title: "Slack".into(),
                    line: slack_connection_line(connection, now, locale).into(),
                    // Saved means its socket is up: the server checked the
                    // tokens with Slack before keeping them.
                    connected: true,
                    busy: removing,
                    error: error.clone().filter(|_| index == 0),
                    action: native_button(
                        "slack-connection-remove",
                        if ja { "解除" } else { "Disconnect" },
                        false,
                        removing,
                        ui_core::ButtonVariant::Outline,
                        cx.surface_listener(move |shell, _event, _window, cx| {
                            shell.remove_automation_connector(connector.clone(), cx)
                        }),
                    ),
                }
            })
            .collect()
    }

    /// The dialog at the window root. One opened for the automation dialog
    /// draws above that one instead ([`Self::account_dialog_layer`]).
    pub(super) fn account_dialog(&self, cx: &mut Context<Self>) -> AnyElement {
        if self
            .issues
            .dialog
            .as_ref()
            .is_some_and(|dialog| dialog.picks_for.is_some())
        {
            return div().into_any_element();
        }
        self.account_dialog_layer(cx)
    }

    /// The dialog opened for the automation dialog, drawn inside it so it
    /// sits above; nothing otherwise.
    pub(super) fn account_dialog_over_automation(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.issues
            .dialog
            .as_ref()
            .is_some_and(|dialog| dialog.picks_for.is_some())
            .then(|| self.account_dialog_layer(cx))
    }

    fn account_dialog_layer(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(dialog) = self.issues.dialog.as_ref() else {
            return div().into_any_element();
        };
        let ja = self.locale() == Locale::Ja;
        let problems = if dialog.attempted {
            dialog.problems(self.locale(), cx)
        } else {
            Vec::new()
        };
        let (title, description) = match (dialog.kind, ja) {
            (AccountKind::Issue(IssueProvider::Jira), true) => (
                "Jira を接続",
                "Atlassian のサイト URL、ログインに使うメールアドレス、API トークンを入力します。",
            ),
            (AccountKind::Issue(IssueProvider::Jira), false) => (
                "Connect Jira",
                "Enter your Atlassian site URL, the email you sign in with, and an API token.",
            ),
            (AccountKind::Issue(_), true) => (
                "Linear を接続",
                "Linear の「設定」から「API」を開き、そこで作成した個人 API キーを入力します。",
            ),
            (AccountKind::Issue(_), false) => (
                "Connect Linear",
                "Enter a personal API key created in Linear's Settings › API.",
            ),
            (AccountKind::Slack, true) => (
                "Slack を接続",
                "Socket Mode の Slack アプリを作成してワークスペースにインストールし、2 つのトークンを貼り付けます。公開 URL は不要です。",
            ),
            (AccountKind::Slack, false) => (
                "Connect Slack",
                "Create a Socket Mode Slack app, install it in your workspace, then paste its two tokens. No public URL is needed.",
            ),
        };
        let mark = match dialog.kind {
            AccountKind::Issue(provider) => provider_mark(provider, 18.0),
            AccountKind::Slack => trigger_icon(TriggerKind::Slack, 18.0),
        };
        let guide = (dialog.kind == AccountKind::Slack).then(|| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(outline_button(
                    "slack-app-create",
                    None,
                    if ja {
                        "Slack アプリを作成"
                    } else {
                        "Create Slack app"
                    },
                    Some("external-link"),
                    cx.surface_listener(|shell, _event, _window, cx| {
                        shell.open_slack_app_setup(cx)
                    }),
                ))
                .child(outline_button(
                    "slack-app-manifest-copy",
                    Some("copy"),
                    if ja {
                        "マニフェストをコピー"
                    } else {
                        "Copy manifest"
                    },
                    None,
                    cx.surface_listener(|shell, _event, _window, cx| {
                        shell.copy_slack_app_manifest(cx)
                    }),
                ))
        });
        let fields = dialog.inputs.iter().map(|(field, input)| {
            div()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p::muted())
                                .child(field.label(ja)),
                        )
                        .when_some(field.help(ja), |label, help| {
                            label.child(
                                div()
                                    .text_size(px(11.5))
                                    .line_height(px(16.0))
                                    .text_color(p::quiet_text())
                                    .child(help),
                            )
                        }),
                )
                .child(
                    input_chrome(input, cx)
                        .w_full()
                        .h(px(32.0))
                        .flex()
                        .items_center()
                        .px(px(8.0))
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(p::card_border())
                        .bg(p::canvas())
                        .text_size(px(crate::settings_view::SETTINGS_CONTROL_TEXT_SIZE))
                        .child(input.clone()),
                )
        });
        let save_label = if ja { "接続" } else { "Connect" };
        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div().flex().items_center().gap(px(8.0)).child(mark).child(
                    div()
                        .text_size(px(15.0))
                        .line_height(px(24.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(title),
                ),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .text_color(p::muted())
                    .child(description),
            )
            .children(guide)
            .children(fields)
            .when(!problems.is_empty() || dialog.error.is_some(), |body| {
                body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .text_size(px(12.0))
                        .text_color(p::error_text())
                        .children(problems.into_iter().map(|problem| div().child(problem)))
                        .when_some(dialog.error.clone(), |list, error| {
                            list.child(div().child(error))
                        }),
                )
            })
            .child(
                div()
                    .mt(px(4.0))
                    .flex()
                    .justify_end()
                    .gap(px(8.0))
                    .child(native_button(
                        "account-dialog-cancel",
                        self.text(T::CancelButtonLabel),
                        false,
                        false,
                        ui_core::ButtonVariant::Outline,
                        cx.surface_listener(|shell, _event, _window, cx| {
                            shell.close_account_dialog(cx)
                        }),
                    ))
                    .child(native_button(
                        "account-dialog-save",
                        save_label,
                        false,
                        dialog.saving,
                        ui_core::ButtonVariant::Primary,
                        cx.surface_listener(|shell, _event, _window, cx| {
                            shell.submit_account_dialog(cx)
                        }),
                    )),
            );
        div()
            .id("account-dialog-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .backdrop_motion(p::backdrop())
            .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                // Over the automation dialog, that one stays open.
                cx.stop_propagation();
                shell.close_account_dialog(cx)
            }))
            .child(
                div()
                    .id("account-dialog")
                    .w(px(ACCOUNT_DIALOG_WIDTH))
                    .max_w_full()
                    .p(px(18.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .shadow_md()
                    .on_click(|_event, _window, cx| cx.stop_propagation())
                    .on_key_down(
                        cx.surface_listener(|shell, event: &KeyDownEvent, window, cx| match event
                            .keystroke
                            .key
                            .as_str()
                        {
                            "escape" => {
                                window.prevent_default();
                                cx.stop_propagation();
                                shell.close_account_dialog(cx);
                            }
                            "enter" => {
                                window.prevent_default();
                                cx.stop_propagation();
                                shell.submit_account_dialog(cx);
                            }
                            _ => {}
                        }),
                    )
                    .child(body)
                    .dialog_content_motion(),
            )
            .into_any_element()
    }
}

/// A row of Settings › Connections: a mark, a name, a status line with its
/// dot, and the row's action.
struct AccountRow {
    mark: AnyElement,
    title: SharedString,
    line: SharedString,
    /// The dot is green: signed in, or the credential has let an event in.
    connected: bool,
    busy: bool,
    error: Option<String>,
    action: AnyElement,
}

impl AccountRow {
    fn render(self) -> Div {
        div()
            .px(px(crate::settings_view::SETTINGS_ROW_PADDING_X))
            .py(px(11.0))
            .flex()
            .items_center()
            .gap(px(12.0))
            .child(div().w(px(18.0)).flex().justify_center().child(self.mark))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(crate::settings_view::SETTINGS_ROW_TITLE_SIZE))
                            .line_height(px(crate::settings_view::SETTINGS_ROW_TITLE_LINE_HEIGHT))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(p::text())
                            .child(self.title),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(px(crate::settings_view::SETTINGS_DESCRIPTION_SIZE))
                            .line_height(px(16.0))
                            .text_color(p::quiet_text())
                            .child(if self.busy {
                                crate::icons::spinner(10.0, p::muted())
                            } else {
                                div()
                                    .size(px(6.0))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(if self.connected {
                                        p::added()
                                    } else {
                                        p::quiet_text()
                                    })
                                    .into_any_element()
                            })
                            .child(div().min_w_0().truncate().child(self.line)),
                    )
                    .when_some(self.error, |column, error| {
                        column.child(
                            div()
                                .text_size(px(crate::settings_view::SETTINGS_DESCRIPTION_SIZE))
                                .text_color(p::error_text())
                                .child(error),
                        )
                    }),
            )
            .child(div().flex_none().child(self.action))
    }
}

/// A titled section of Settings › Connections: its heading with an add
/// button, then its rows in one card. `placeholder` stands in for no rows.
fn connections_section(
    title: &'static str,
    description: &'static str,
    add: Option<AnyElement>,
    rows: Vec<AccountRow>,
    placeholder: Option<AnyElement>,
    error: Option<&'static str>,
) -> AnyElement {
    let card = super::settings::settings_card()
        .w_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .children(rows.into_iter().enumerate().map(|(index, row)| {
            div()
                .id(("connections-row", index))
                .when(index > 0, |row| {
                    row.border_t_1().border_color(p::card_border_alpha(0.3))
                })
                .child(row.render())
        }))
        .children(placeholder);
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .px(px(2.0))
                .flex()
                .items_end()
                .gap(px(16.0))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(crate::settings_view::SETTINGS_SECTION_TITLE_SIZE))
                                .line_height(px(
                                    crate::settings_view::SETTINGS_SECTION_TITLE_LINE_HEIGHT,
                                ))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(p::text())
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(crate::settings_view::SETTINGS_DESCRIPTION_SIZE))
                                .text_color(p::muted())
                                .child(description),
                        ),
                )
                .children(add.map(|add| div().flex_none().child(add))),
        )
        .child(card)
        .when_some(error, |section, error| {
            section.child(
                div()
                    .px(px(2.0))
                    .text_size(px(crate::settings_view::SETTINGS_DESCRIPTION_SIZE))
                    .text_color(p::error_text())
                    .child(error),
            )
        })
        .into_any_element()
}

/// A small outlined button: an optional leading icon, its label, and an
/// optional trailing icon (`external-link` for one that leaves the app).
pub(in crate::shell) fn outline_button(
    id: &'static str,
    leading: Option<&'static str>,
    label: &'static str,
    trailing: Option<&'static str>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let layout = ui_core::ButtonLayout::for_size(ui_core::ControlSize::Small);
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .h(px(layout.height))
        .px(px(layout.padding_x))
        .flex()
        .items_center()
        .gap(px(5.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(p::card_border())
        .bg(p::card_bg())
        .text_size(px(layout.font_size))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(p::text())
        .cursor_pointer()
        .hover(|style| style.bg(p::hover()))
        .on_click(on_click)
        .when_some(leading, |button, name| {
            button.child(icon(name, 13.0, p::icon_fg()))
        })
        .child(label)
        .when_some(trailing, |button, name| {
            button.child(icon(name, 12.0, p::icon_fg()))
        })
        .into_any_element()
}

/// An issue's key in a fixed column, so titles line up.
fn issue_key(issue: &ProjectIssue, width: f32, size: f32) -> AnyElement {
    div()
        .w(px(width))
        .flex_none()
        .truncate()
        .text_size(px(size))
        .text_color(p::muted())
        .child(issue.display_key.clone())
        .into_any_element()
}

/// A key cap, as the palette's footer draws them.
fn keycap(label: String) -> AnyElement {
    div()
        .h(px(18.0))
        .min_w(px(18.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .border_1()
        .border_color(p::card_border())
        .bg(p::workspace_bg())
        .px(px(4.0))
        .text_size(px(10.5))
        .text_color(p::muted())
        .child(label)
        .into_any_element()
}

/// A provider's mark in its own colours (GitHub's follows the theme).
pub(super) fn provider_mark(provider: IssueProvider, size: f32) -> AnyElement {
    gpui::img(provider_image(provider, p::is_dark()))
        .size(px(size))
        .flex_none()
        .into_any_element()
}

const GITHUB_MARK: &str = "M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013 8.013 0 0016 8c0-4.42-3.58-8-8-8z";

fn provider_svg(provider: IssueProvider, dark: bool) -> String {
    match provider {
        IssueProvider::Github => format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path fill="{}" fill-rule="evenodd" d="{GITHUB_MARK}"/></svg>"#,
            if dark { "#e6edf3" } else { "#1f2328" }
        ),
        IssueProvider::Linear => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><defs><clipPath id="c"><circle cx="50" cy="50" r="46"/></clipPath></defs><circle cx="50" cy="50" r="46" fill="#5e6ad2"/><g clip-path="url(#c)" stroke="#ffffff" stroke-width="7"><path d="M-10 50 L50 110"/><path d="M-10 26 L74 110"/><path d="M-10 2 L98 110"/><path d="M10 -2 L112 100"/></g></svg>"##.into(),
        IssueProvider::Jira => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><path d="M50 4 L96 50 L50 96 L4 50 Z" fill="#2684ff"/><path d="M50 30 L70 50 L50 70 L30 50 Z" fill="#ffffff"/></svg>"##.into(),
    }
}

/// The mark rasterized once per provider and theme. The PNG decoder path
/// keeps the colours right on every renderer.
fn provider_image(provider: IssueProvider, dark: bool) -> Arc<GpuiImage> {
    use std::sync::{Mutex, OnceLock};
    /// Rasterized marks by provider and dark GitHub variant.
    type Marks = Mutex<HashMap<(usize, bool), Arc<GpuiImage>>>;
    static CACHE: OnceLock<Marks> = OnceLock::new();
    let key = (
        provider_index(provider),
        dark && provider == IssueProvider::Github,
    );
    CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .entry(key)
        .or_insert_with(|| {
            Arc::new(GpuiImage::from_bytes(
                ImageFormat::Png,
                rasterize(provider_svg(provider, key.1).as_bytes()),
            ))
        })
        .clone()
}

fn rasterize(source: &[u8]) -> Vec<u8> {
    const RASTER_SIZE: f32 = 96.0;
    let tree = usvg::Tree::from_data(source, &usvg::Options::default())
        .expect("provider marks are valid SVG");
    let scale = RASTER_SIZE / tree.size().width().max(tree.size().height());
    let mut pixmap = tiny_skia::Pixmap::new(
        (tree.size().width() * scale).ceil() as u32,
        (tree.size().height() * scale).ceil() as u32,
    )
    .expect("provider marks have a size");
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap
        .encode_png()
        .expect("a rasterized mark encodes as PNG")
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::super::test_host::{open_fixture_project, open_window_holding_requests};
    use super::*;
    use crate::accessibility::AccessibilityAction;

    fn issues_json() -> serde_json::Value {
        let issue = |provider: &str,
                     id: &str,
                     key: &str,
                     title: &str,
                     mine: bool,
                     updated: &str| {
            serde_json::json!({
                "provider": provider, "id": id, "display_key": key, "title": title,
                "body_preview": "After login the app opens /home.", "url": format!("https://example.test/{id}"),
                "state": "open", "labels": [], "assignee": null, "assigned_to_me": mine,
                "repository_or_team": "fixture", "updated_at": updated,
            })
        };
        serde_json::json!({
            "issues": [
                issue("github", "1482", "#1482", "Login redirect falls back to /home", true, "2026-12-28T08:00:00Z"),
                issue("linear", "u-412", "ENG-412", "Constant-time compare", false, "2026-12-27T08:00:00Z"),
            ],
            "providers": [
                {"provider": "github", "connected": true, "account_label": "octo-dev"},
                {"provider": "linear", "connected": true, "account_label": "Me"},
                {"provider": "jira", "connected": false, "account_label": null},
            ],
        })
    }

    fn settle(clock: &crate::shell::host::ManualClock, cx: &mut gpui::VisualTestContext) {
        for _ in 0..10 {
            let tick = Duration::from_millis(50);
            clock.advance(tick);
            cx.executor().advance_clock(tick);
            cx.run_until_parked();
        }
    }

    struct Fixture {
        shell: Entity<ChroShell>,
        host: Rc<super::super::test_host::TestHost>,
        clock: Rc<crate::shell::host::ManualClock>,
        tab: TabId,
    }

    impl Fixture {
        /// Answers every held issue request with the fixture's issues.
        fn answer(&self, cx: &mut gpui::VisualTestContext) {
            settle(&self.clock, cx);
            while !self.host.held_requests().is_empty() {
                self.host.answer_held_request(200, issues_json());
                settle(&self.clock, cx);
            }
        }

        fn send(&self, cx: &mut gpui::VisualTestContext) {
            let (shell, tab) = (self.shell.clone(), self.tab);
            cx.update(|window, cx| {
                shell.update(cx, |shell, cx| {
                    shell.perform_accessibility_action(
                        AccessibilityAction {
                            control: format!("composer.submit:{tab}"),
                            action: accesskit::Action::Click,
                            value: None,
                        },
                        window,
                        cx,
                    )
                })
            });
        }
    }

    /// A window on the fixture project whose issue list the test answers.
    fn window_with_issues(cx: &mut gpui::TestAppContext) -> (Fixture, gpui::VisualTestContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx, host) =
            open_window_holding_requests(clock.clone(), "/issues", cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        let tab = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.ensure_project_issues(project, cx);
                shell.active_surface_tab().expect("the Home tab").id
            })
        });
        settle(&clock, cx);
        assert!(
            !host.held_requests().is_empty(),
            "the window asks for the project's issues"
        );
        let fixture = Fixture {
            shell,
            host,
            clock,
            tab,
        };
        fixture.answer(cx);
        (fixture, window_cx)
    }

    #[gpui::test]
    fn an_issue_picked_in_the_picker_rides_the_prompt_as_context(cx: &mut gpui::TestAppContext) {
        let (fixture, mut window_cx) = window_with_issues(cx);
        let cx = &mut window_cx;
        let (shell, tab) = (fixture.shell.clone(), fixture.tab);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                let project = shell.issue_project(tab, cx).expect("the fixture project");
                assert_eq!(suggested(shell.project_issues(project)).len(), 1);
                shell.open_issue_picker(tab, window, cx);
            })
        });
        fixture.answer(cx);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.issue_picker_query_changed("1482".into(), cx);
                assert_eq!(shell.issue_picker_row_count(), 1);
                shell.choose_issue_picker_row(None, false, window, cx);
                assert!(!shell.issues.picker_open());
                assert_eq!(shell.attached_issues(tab)[0].display_key, "#1482");
                let composer = shell.composers[&tab].clone();
                composer.update(cx, |input, cx| input.set_content("Fix it", cx));
            })
        });
        settle(&fixture.clock, cx);
        fixture.send(cx);
        let prompts = cx.update(|_, cx| shell.read(cx).api.drain_prompts());
        let prompt = &prompts.last().expect("the send queued a prompt").prompt;
        assert!(
            prompt.starts_with("<context>\n<issue provider=\"github\" key=\"#1482\""),
            "{prompt}"
        );
        assert!(prompt.contains("<excerpt>After login the app opens /home.</excerpt>"));
        assert!(prompt.ends_with("</context>\nFix it"), "{prompt}");
        cx.update(|_, cx| assert!(shell.read(cx).attached_issues(tab).is_empty()));
    }

    #[gpui::test]
    fn start_now_with_an_empty_composer_sends_the_issue_under_its_title(
        cx: &mut gpui::TestAppContext,
    ) {
        let (fixture, mut window_cx) = window_with_issues(cx);
        let cx = &mut window_cx;
        let (shell, tab) = (fixture.shell.clone(), fixture.tab);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| shell.open_issue_picker(tab, window, cx))
        });
        fixture.answer(cx);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                // The recent section follows the assigned one.
                assert!(shell.handle_issue_picker_key("down", false, window, cx));
                assert!(shell.handle_issue_picker_key("enter", true, window, cx));
            })
        });
        let prompts = cx.update(|_, cx| shell.read(cx).api.drain_prompts());
        let queued = prompts.last().expect("start now queued a prompt");
        assert_eq!(queued.title, "ENG-412 Constant-time compare");
        assert!(
            queued.prompt.contains("key=\"ENG-412\""),
            "{}",
            queued.prompt
        );
        assert!(queued
            .prompt
            .ends_with(crate::issues::default_instruction(Locale::En)));
    }

    /// Settings › Connections has no signing key list; Slack connects with
    /// two tokens and no workspace ID, and the row names the workspace the
    /// server read from the bot token.
    #[gpui::test]
    fn slack_connects_with_two_tokens_and_lists_its_workspace_by_name(
        cx: &mut gpui::TestAppContext,
    ) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx, host) =
            open_window_holding_requests(clock.clone(), "/automation-slack-connections", cx);
        let cx = &mut window_cx;
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.settings_state.settings_section =
                    crate::settings_view::SettingsSection::Connections;
                shell.open_settings(cx);
            })
        });
        settle(&clock, cx);
        assert_eq!(host.held_requests(), ["/rpc/automation-slack-connections"]);
        host.answer_held_request(200, serde_json::json!([]));
        settle(&clock, cx);
        assert!(cx.debug_bounds("slack-connection-add").is_some());
        assert!(
            cx.debug_bounds("webhook-key-add").is_none(),
            "signing keys belong to their automations"
        );
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_account_dialog(AccountKind::Slack, window, cx);
                let dialog = shell.issues.dialog.as_ref().expect("the dialog");
                assert_eq!(
                    dialog
                        .inputs
                        .iter()
                        .map(|(field, _)| *field)
                        .collect::<Vec<_>>(),
                    [AccountField::SlackAppToken, AccountField::SlackBotToken],
                    "no workspace ID to type"
                );
            })
        });
        settle(&clock, cx);
        for selector in ["slack-app-create", "slack-app-manifest-copy"] {
            assert!(cx.debug_bounds(selector).is_some(), "{selector} is drawn");
        }
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.copy_slack_app_manifest(cx);
                shell.submit_account_dialog(cx);
                let dialog = shell.issues.dialog.as_ref().expect("the dialog");
                assert!(dialog.attempted && !dialog.saving, "nothing is sent");
                assert_eq!(
                    dialog.problems(Locale::En, cx),
                    [
                        CredentialFormError::AppTokenInvalid.text(Locale::En),
                        CredentialFormError::BotTokenInvalid.text(Locale::En)
                    ]
                );
                for (field, input) in dialog.inputs.clone() {
                    let value = match field {
                        AccountField::SlackAppToken => "xapp-1-A0-abc",
                        _ => "xoxb-1-2-def",
                    };
                    input.update(cx, |input, cx| input.set_content(value, cx));
                }
                shell.submit_account_dialog(cx);
                assert!(shell.issues.dialog.as_ref().unwrap().saving);
            })
        });
        let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        let manifest: serde_json::Value =
            serde_json::from_str(&copied.expect("the manifest was copied")).unwrap();
        assert_eq!(manifest, slack_app_manifest());
        settle(&clock, cx);
        assert_eq!(
            host.held_requests(),
            ["/rpc/automation-slack-connections"],
            "the save"
        );
        let saved = serde_json::json!({
            "workspace": "T04DEMO001", "workspace_name": "Acme",
            "has_bot_token": true, "last_received_at": null,
        });
        host.answer_held_request(200, saved.clone());
        settle(&clock, cx);
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(!shell.issues.dialog_open());
            let listed = shell.automations.connectors.slack();
            assert_eq!(listed.len(), 1, "listed from the save's answer");
            assert_eq!(slack_workspace_name(&listed[0]), "Acme");
        });
        assert_eq!(
            host.held_requests(),
            ["/rpc/automation-slack-connections"],
            "the refetch"
        );
        host.answer_held_request(200, serde_json::json!([saved]));
        settle(&clock, cx);
        cx.update(|_, cx| {
            let line = slack_connection_line(
                &shell.read(cx).automations.connectors.slack()[0],
                shell.read(cx).utc_now(),
                Locale::Ja,
            );
            assert!(line.starts_with("Acme · Socket Mode"), "{line}");
        });
    }
}
