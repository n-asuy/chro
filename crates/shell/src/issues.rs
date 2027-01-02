//! Issues from GitHub, Linear and Jira as the composer offers them: which
//! rows a new chat suggests, how the picker splits and filters them, how an
//! account reads in Settings › Connections, and the context an attached
//! issue adds to a prompt. Nothing here draws or talks to the server.

use chrono::{DateTime, Utc};
use server_contract::util::escape_xml_attr;
use ui_core::i18n::Locale;

pub use server_contract::{
    IssueAccountStatus, IssueProvider, ProjectIssue, ProjectIssuesQuery, SaveIssueAccountRequest,
};

/// The providers in the order every list shows them.
pub const PROVIDERS: [IssueProvider; 3] = [
    IssueProvider::Github,
    IssueProvider::Linear,
    IssueProvider::Jira,
];

/// Rows the new chat suggests above its composer.
pub const SUGGESTED_ROWS: usize = 4;

/// Rows the `@` popover lists among files and sessions before the issues
/// category is opened.
pub const MENTION_ROWS: usize = 4;

/// How many issues one fetch asks for: the server's page.
pub const FETCH_LIMIT: usize = 100;

pub fn provider_name(provider: IssueProvider) -> &'static str {
    match provider {
        IssueProvider::Github => "GitHub",
        IssueProvider::Linear => "Linear",
        IssueProvider::Jira => "Jira",
    }
}

/// Position of a provider in [`PROVIDERS`].
pub fn provider_index(provider: IssueProvider) -> usize {
    match provider {
        IssueProvider::Github => 0,
        IssueProvider::Linear => 1,
        IssueProvider::Jira => 2,
    }
}

/// One issue's identity across providers: its provider and its id there.
pub fn same_issue(left: &ProjectIssue, right: &ProjectIssue) -> bool {
    left.provider == right.provider && left.id == right.id
}

/// Whether an issue matches what was typed: its key or its title, ignoring
/// case. A bare number finds a GitHub issue by its `#` key.
pub fn matches_query(issue: &ProjectIssue, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let key = issue.display_key.to_lowercase();
    key.contains(&query)
        || key.trim_start_matches('#') == query.trim_start_matches('#')
        || issue.title.to_lowercase().contains(&query)
}

/// The issues assigned to the signed-in accounts, newest first, at most
/// [`SUGGESTED_ROWS`]. Empty when nothing is connected or nothing is assigned,
/// so the new chat shows nothing.
pub fn suggested(issues: &[ProjectIssue]) -> Vec<&ProjectIssue> {
    newest_first(issues.iter().filter(|issue| issue.assigned_to_me))
        .into_iter()
        .take(SUGGESTED_ROWS)
        .collect()
}

fn newest_first<'a>(issues: impl Iterator<Item = &'a ProjectIssue>) -> Vec<&'a ProjectIssue> {
    let mut issues: Vec<_> = issues.collect();
    issues.sort_by_key(|issue| std::cmp::Reverse(issue.updated_at));
    issues
}

/// The picker's two sections. An issue is listed once: under 自分の担当
/// when it is assigned to the signed-in account, otherwise under 最近更新された課題.
#[derive(Debug, Default, PartialEq)]
pub struct PickerSections<'a> {
    pub assigned: Vec<&'a ProjectIssue>,
    pub recent: Vec<&'a ProjectIssue>,
}

impl<'a> PickerSections<'a> {
    pub fn new(issues: &'a [ProjectIssue], filter: Option<IssueProvider>, query: &str) -> Self {
        let mut sections = Self::default();
        for issue in newest_first(issues.iter()) {
            if filter.is_some_and(|provider| provider != issue.provider)
                || !matches_query(issue, query)
            {
                continue;
            }
            if issue.assigned_to_me {
                sections.assigned.push(issue);
            } else {
                sections.recent.push(issue);
            }
        }
        sections
    }

    /// The rows in keyboard order: the assigned section, then the recent one.
    pub fn rows(&self) -> impl Iterator<Item = &'a ProjectIssue> + '_ {
        self.assigned.iter().chain(self.recent.iter()).copied()
    }

    pub fn len(&self) -> usize {
        self.assigned.len() + self.recent.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, index: usize) -> Option<&'a ProjectIssue> {
        self.rows().nth(index)
    }
}

/// The provider chips of the picker: すべて then each provider, with how many
/// issues match the typed query under each. Providers with no issue at all
/// are left out.
pub fn provider_counts(
    issues: &[ProjectIssue],
    query: &str,
) -> Vec<(Option<IssueProvider>, usize)> {
    let matching: Vec<_> = issues
        .iter()
        .filter(|issue| matches_query(issue, query))
        .collect();
    let mut counts = vec![(None, matching.len())];
    for provider in PROVIDERS {
        if issues.iter().any(|issue| issue.provider == provider) {
            let count = matching
                .iter()
                .filter(|issue| issue.provider == provider)
                .count();
            counts.push((Some(provider), count));
        }
    }
    counts
}

/// Adds issues found by a server search to the issues already listed,
/// skipping the ones already there.
pub fn merge_issues(listed: &mut Vec<ProjectIssue>, found: Vec<ProjectIssue>) {
    for issue in found {
        if !listed.iter().any(|known| same_issue(known, &issue)) {
            listed.push(issue);
        }
    }
}

/// How long ago an issue changed, in the words of each language: `2時間前`,
/// `昨日`, `1週間前`; `2h`, `1d`, `1w`.
pub fn updated_label(updated_at: DateTime<Utc>, now: DateTime<Utc>, locale: Locale) -> String {
    if locale != Locale::Ja {
        return backend_protocol::relative_time(updated_at, now);
    }
    let minutes = (now - updated_at).num_minutes().max(0);
    let hours = minutes / 60;
    let days = hours / 24;
    if minutes < 1 {
        "たった今".into()
    } else if minutes < 60 {
        format!("{minutes}分前")
    } else if hours < 24 {
        format!("{hours}時間前")
    } else if days < 2 {
        "昨日".into()
    } else if days < 7 {
        format!("{days}日前")
    } else if days < 30 {
        format!("{}週間前", days / 7)
    } else if days < 365 {
        format!("{}か月前", days / 30)
    } else {
        format!("{}年前", days / 365)
    }
}

/// The trailing detail of an issue row: its repository or team, then its age.
pub fn row_detail(issue: &ProjectIssue, now: DateTime<Utc>, locale: Locale) -> String {
    format!(
        "{} · {}",
        issue.repository_or_team,
        updated_label(issue.updated_at, now, locale)
    )
}

/// The `<issue>` entry an attached issue adds to a prompt's context block:
/// what the agent needs to find and read it without asking.
pub fn issue_context_tag(issue: &ProjectIssue) -> String {
    let provider = match issue.provider {
        IssueProvider::Github => "github",
        IssueProvider::Linear => "linear",
        IssueProvider::Jira => "jira",
    };
    let mut lines = vec![
        format!(
            "<issue provider=\"{provider}\" key=\"{}\" url=\"{}\" state=\"{}\" source=\"{}\">",
            escape_xml_attr(&issue.display_key),
            escape_xml_attr(&issue.url),
            escape_xml_attr(&issue.state),
            escape_xml_attr(&issue.repository_or_team),
        ),
        format!("<title>{}</title>", escape_xml_attr(&issue.title)),
    ];
    if !issue.labels.is_empty() {
        lines.push(format!(
            "<labels>{}</labels>",
            escape_xml_attr(&issue.labels.join(", "))
        ));
    }
    let excerpt = issue.body_preview.trim();
    if !excerpt.is_empty() {
        lines.push(format!("<excerpt>{}</excerpt>", escape_xml_attr(excerpt)));
    }
    lines.push("</issue>".into());
    lines.join("\n")
}

/// The prompt as sent with issues attached: their entries join the context
/// block the prompt starts with, or start one. Clients show only the typed
/// text; the agent reads the issues from the block.
pub fn attach_issue_context(prompt: &str, issues: &[ProjectIssue]) -> String {
    if issues.is_empty() {
        return prompt.to_owned();
    }
    let tags = issues
        .iter()
        .map(issue_context_tag)
        .collect::<Vec<_>>()
        .join("\n");
    if let Some((block, rest)) = domain_rules::prompt_markup::leading_context_block(prompt) {
        let inner_end = block.len() - "\n</context>".len();
        let block = format!("{}\n{tags}\n</context>", &block[..inner_end]);
        return if rest.is_empty() {
            block
        } else {
            format!("{block}\n{rest}")
        };
    }
    let block = format!("<context>\n{tags}\n</context>");
    if prompt.is_empty() {
        block
    } else {
        format!("{block}\n{prompt}")
    }
}

/// What a send with issues but no typed text asks the agent to do.
pub fn default_instruction(locale: Locale) -> &'static str {
    match locale {
        Locale::Ja => "この課題を調査して対応してください。",
        Locale::En => "Investigate and resolve this issue.",
    }
}

/// The session title of a send with issues but no typed text.
pub fn issue_title(issue: &ProjectIssue) -> String {
    format!("{} {}", issue.display_key, issue.title)
}

/// How an account row reads in Settings › Connections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountSummary {
    pub connected: bool,
    pub line: String,
}

pub fn account_summary(
    provider: IssueProvider,
    status: Option<&IssueAccountStatus>,
    locale: Locale,
) -> AccountSummary {
    let ja = locale == Locale::Ja;
    let Some(status) = status else {
        return AccountSummary {
            connected: false,
            line: if ja { "確認中…" } else { "Checking…" }.into(),
        };
    };
    let label = status.account_label.as_deref().unwrap_or_default();
    let line = match (provider, status.connected, ja) {
        (IssueProvider::Github, true, true) => format!("gh で認証済み · {label}"),
        (IssueProvider::Github, true, false) => format!("Signed in with gh · {label}"),
        (IssueProvider::Github, false, true) => {
            "gh にログインしていません。ターミナルで gh auth login を実行してください。".into()
        }
        (IssueProvider::Github, false, false) => {
            "Not signed in to gh · run gh auth login in a terminal".into()
        }
        (_, true, true) => format!("接続済み · {label}"),
        (_, true, false) => format!("Connected · {label}"),
        (_, false, true) => "未接続".into(),
        (_, false, false) => "Not connected".into(),
    };
    AccountSummary {
        connected: status.connected,
        line,
    }
}

/// The connect dialog of Linear or Jira as typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountForm {
    pub token: String,
    pub site_url: String,
    pub email: String,
}

/// Why a connect dialog cannot be sent yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountFormError {
    TokenRequired,
    SiteRequired,
    SiteNotHttps,
    EmailInvalid,
}

impl AccountFormError {
    pub fn text(self, locale: Locale) -> &'static str {
        let ja = locale == Locale::Ja;
        match self {
            Self::TokenRequired if ja => "API キーを入力してください。",
            Self::TokenRequired => "Enter the API key.",
            Self::SiteRequired if ja => "サイト URL を入力してください。",
            Self::SiteRequired => "Enter the site URL.",
            Self::SiteNotHttps if ja => {
                "サイト URL は https://example.atlassian.net の形式で入力してください。"
            }
            Self::SiteNotHttps => "Enter the site URL as https://example.atlassian.net.",
            Self::EmailInvalid if ja => "正しいメールアドレスを入力してください。",
            Self::EmailInvalid => "Enter the email address.",
        }
    }
}

impl AccountForm {
    /// The request to save, or every problem to show. The server checks the
    /// credentials with the provider before it keeps them.
    pub fn request(
        &self,
        provider: IssueProvider,
    ) -> Result<SaveIssueAccountRequest, Vec<AccountFormError>> {
        let mut errors = Vec::new();
        let token = self.token.trim();
        if token.is_empty() {
            errors.push(AccountFormError::TokenRequired);
        }
        let (site_url, email) = if provider == IssueProvider::Jira {
            let site = self.site_url.trim().trim_end_matches('/');
            if site.is_empty() {
                errors.push(AccountFormError::SiteRequired);
            } else if !site.starts_with("https://") || site.len() <= "https://".len() {
                errors.push(AccountFormError::SiteNotHttps);
            }
            let email = self.email.trim();
            if !email.contains('@') {
                errors.push(AccountFormError::EmailInvalid);
            }
            (Some(format!("{site}/")), Some(email.to_owned()))
        } else {
            (None, None)
        };
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(SaveIssueAccountRequest {
            token: token.to_owned(),
            site_url,
            email,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    fn issue(
        provider: IssueProvider,
        key: &str,
        title: &str,
        mine: bool,
        updated: &str,
    ) -> ProjectIssue {
        ProjectIssue {
            provider,
            id: key.trim_start_matches('#').into(),
            display_key: key.into(),
            title: title.into(),
            body_preview: String::new(),
            url: format!("https://example.test/{key}"),
            state: "open".into(),
            labels: vec![],
            assignee: mine.then(|| "me".into()),
            assigned_to_me: mine,
            repository_or_team: "chro".into(),
            updated_at: at(updated),
        }
    }

    fn sample() -> Vec<ProjectIssue> {
        vec![
            issue(
                IssueProvider::Jira,
                "OPS-88",
                "Invoice PDF dates are shown in UTC",
                true,
                "2026-12-25T10:00:00Z",
            ),
            issue(
                IssueProvider::Github,
                "#1482",
                "Login redirect falls back to /home",
                true,
                "2026-12-28T08:00:00Z",
            ),
            issue(
                IssueProvider::Linear,
                "ENG-405",
                "Inbox unread count resets",
                false,
                "2026-12-23T10:00:00Z",
            ),
            issue(
                IssueProvider::Linear,
                "ENG-412",
                "Constant-time compare",
                true,
                "2026-12-27T10:00:00Z",
            ),
            issue(
                IssueProvider::Github,
                "#1475",
                "Theme switch flickers",
                true,
                "2026-12-24T10:00:00Z",
            ),
            issue(
                IssueProvider::Github,
                "#1469",
                "IME input doubles",
                false,
                "2026-12-20T10:00:00Z",
            ),
        ]
    }

    #[test]
    fn a_new_chat_suggests_at_most_four_assigned_issues_newest_first() {
        let issues = sample();
        let keys: Vec<_> = suggested(&issues)
            .iter()
            .map(|issue| issue.display_key.as_str())
            .collect();
        assert_eq!(keys, ["#1482", "ENG-412", "OPS-88", "#1475"]);
        let unassigned: Vec<_> = issues.into_iter().filter(|i| !i.assigned_to_me).collect();
        assert!(
            suggested(&unassigned).is_empty(),
            "nothing assigned shows nothing"
        );
    }

    #[test]
    fn the_picker_lists_assigned_then_recent_and_filters_by_provider_and_query() {
        let issues = sample();
        let sections = PickerSections::new(&issues, None, "");
        assert_eq!(sections.assigned.len(), 4);
        assert_eq!(
            sections
                .recent
                .iter()
                .map(|i| i.display_key.as_str())
                .collect::<Vec<_>>(),
            ["ENG-405", "#1469"]
        );
        assert_eq!(sections.get(4).unwrap().display_key, "ENG-405");
        let linear = PickerSections::new(&issues, Some(IssueProvider::Linear), "");
        assert_eq!(linear.len(), 2);
        let by_number = PickerSections::new(&issues, None, "1482");
        assert_eq!(
            by_number
                .rows()
                .map(|i| i.display_key.as_str())
                .collect::<Vec<_>>(),
            ["#1482"]
        );
        let by_title = PickerSections::new(&issues, None, "THEME");
        assert_eq!(by_title.get(0).unwrap().display_key, "#1475");
        assert!(PickerSections::new(&issues, None, "nothing like this").is_empty());
    }

    #[test]
    fn provider_chips_count_the_matching_issues_of_each_connected_provider() {
        let issues = sample();
        assert_eq!(
            provider_counts(&issues, ""),
            vec![
                (None, 6),
                (Some(IssueProvider::Github), 3),
                (Some(IssueProvider::Linear), 2),
                (Some(IssueProvider::Jira), 1),
            ]
        );
        let github_only: Vec<_> = issues
            .iter()
            .filter(|i| i.provider == IssueProvider::Github)
            .cloned()
            .collect();
        assert_eq!(
            provider_counts(&github_only, "theme"),
            vec![(None, 1), (Some(IssueProvider::Github), 1)]
        );
    }

    #[test]
    fn server_search_results_join_the_list_once() {
        let mut listed = sample();
        let mut found = vec![issue(
            IssueProvider::Github,
            "#901",
            "Old crash",
            false,
            "2026-01-01T00:00:00Z",
        )];
        found.push(listed[1].clone());
        merge_issues(&mut listed, found);
        assert_eq!(listed.len(), 7);
        assert_eq!(listed[6].display_key, "#901");
    }

    #[test]
    fn ages_read_like_each_language() {
        let now = at("2026-12-28T10:00:00Z");
        let cases = [
            ("2026-12-28T08:00:00Z", "2時間前", "2h"),
            ("2026-12-27T09:00:00Z", "昨日", "1d"),
            ("2026-12-25T10:00:00Z", "3日前", "3d"),
            ("2026-12-21T10:00:00Z", "1週間前", "1w"),
            ("2026-12-13T10:00:00Z", "2週間前", "2w"),
            ("2026-12-28T09:55:00Z", "5分前", "5m"),
        ];
        for (updated, ja, en) in cases {
            assert_eq!(updated_label(at(updated), now, Locale::Ja), ja);
            assert_eq!(updated_label(at(updated), now, Locale::En), en);
        }
        let issues = sample();
        assert_eq!(row_detail(&issues[1], now, Locale::Ja), "chro · 2時間前");
    }

    #[test]
    fn attached_issues_join_the_leading_context_block_or_start_one() {
        let mut picked = sample()[1].clone();
        picked.body_preview = "After login the app opens /home & drops ?next=".into();
        picked.labels = vec!["bug".into()];
        let tag = issue_context_tag(&picked);
        assert!(tag.starts_with(
            "<issue provider=\"github\" key=\"#1482\" url=\"https://example.test/#1482\" state=\"open\" source=\"chro\">"
        ));
        assert!(tag.contains("<title>Login redirect falls back to /home</title>"));
        assert!(tag.contains("<labels>bug</labels>"));
        assert!(
            tag.contains("<excerpt>After login the app opens /home &amp; drops ?next=</excerpt>")
        );

        let alone = attach_issue_context("Fix it", std::slice::from_ref(&picked));
        assert_eq!(alone, format!("<context>\n{tag}\n</context>\nFix it"));
        let with_file = attach_issue_context(
            "<context>\n<file path=\"src/a.rs\" />\n</context>\nFix it",
            std::slice::from_ref(&picked),
        );
        assert_eq!(
            with_file,
            format!("<context>\n<file path=\"src/a.rs\" />\n{tag}\n</context>\nFix it")
        );
        // The transcript shows the typed text and keeps the known entries.
        let parsed = domain_rules::prompt_markup::parse_context_from_content(&with_file);
        assert_eq!(parsed.text, "Fix it");
        assert_eq!(parsed.context_entries.len(), 1);
        assert_eq!(attach_issue_context("Fix it", &[]), "Fix it");
    }

    #[test]
    fn account_rows_say_how_each_provider_is_signed_in() {
        let github = IssueAccountStatus {
            provider: IssueProvider::Github,
            connected: true,
            account_label: Some("octo-dev".into()),
        };
        assert_eq!(
            account_summary(IssueProvider::Github, Some(&github), Locale::Ja).line,
            "gh で認証済み · octo-dev"
        );
        let jira = IssueAccountStatus {
            provider: IssueProvider::Jira,
            connected: false,
            account_label: None,
        };
        let summary = account_summary(IssueProvider::Jira, Some(&jira), Locale::En);
        assert!(!summary.connected);
        assert_eq!(summary.line, "Not connected");
        assert_eq!(
            account_summary(IssueProvider::Linear, None, Locale::Ja).line,
            "確認中…"
        );
    }

    #[test]
    fn the_connect_form_needs_a_key_and_for_jira_an_https_site_and_an_email() {
        let linear = AccountForm {
            token: "  lin_api_x ".into(),
            ..Default::default()
        };
        let request = linear.request(IssueProvider::Linear).unwrap();
        assert_eq!(
            (request.token.as_str(), request.site_url, request.email),
            ("lin_api_x", None, None)
        );
        assert_eq!(
            AccountForm::default()
                .request(IssueProvider::Jira)
                .unwrap_err(),
            vec![
                AccountFormError::TokenRequired,
                AccountFormError::SiteRequired,
                AccountFormError::EmailInvalid
            ]
        );
        let jira = AccountForm {
            token: "t".into(),
            site_url: "http://org.atlassian.net".into(),
            email: "me@example.org".into(),
        };
        assert_eq!(
            jira.request(IssueProvider::Jira).unwrap_err(),
            vec![AccountFormError::SiteNotHttps]
        );
        let jira = AccountForm {
            site_url: "https://org.atlassian.net/".into(),
            ..jira
        };
        let request = jira.request(IssueProvider::Jira).unwrap();
        assert_eq!(
            request.site_url.as_deref(),
            Some("https://org.atlassian.net/")
        );
        assert_eq!(request.email.as_deref(), Some("me@example.org"));
    }
}
