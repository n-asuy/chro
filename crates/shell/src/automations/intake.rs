//! External triggers as the UI reads them: what each trigger kind is called,
//! how its conditions read on a row, which variables its prompt may use, how
//! an intake's status reads, and the line naming where a run came from.
//!
//! The wording lives here rather than in the shared catalogue: it is the one
//! place these labels are defined, and every surface (the tab, the dialog,
//! the conversation, the approval card) reads it from here.

use backend_protocol::{AutomationOrigin, AutomationTrigger, GithubAutomationEvent, IntakeStatus};
use ui_core::i18n::Locale;

/// The text for `locale`: Japanese or English.
pub(crate) fn localized(locale: Locale, ja: &'static str, en: &'static str) -> &'static str {
    match locale {
        Locale::Ja => ja,
        Locale::En => en,
    }
}

/// What starts an automation, as the dialog's segmented control offers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TriggerKind {
    Schedule,
    Slack,
    Linear,
    Github,
    Webhook,
    Plugin,
}

impl TriggerKind {
    /// The dialog's choices, in its order.
    pub(crate) const CHOICES: [Self; 5] = [
        Self::Schedule,
        Self::Slack,
        Self::Linear,
        Self::Github,
        Self::Webhook,
    ];

    /// The kind of a trigger; `None` for one from a newer server, which the
    /// dialog keeps as it is.
    pub(crate) fn of(trigger: &AutomationTrigger) -> Option<Self> {
        match trigger {
            AutomationTrigger::Schedule | AutomationTrigger::Manual => Some(Self::Schedule),
            AutomationTrigger::SlackMention { .. } => Some(Self::Slack),
            AutomationTrigger::LinearAssigned { .. } => Some(Self::Linear),
            AutomationTrigger::GithubEvent { .. } => Some(Self::Github),
            AutomationTrigger::Webhook { .. } => Some(Self::Webhook),
            AutomationTrigger::Unknown(_) if trigger.as_plugin().is_some() => Some(Self::Plugin),
            AutomationTrigger::Other(_) | AutomationTrigger::Unknown(_) => None,
        }
    }

    /// Product names stay as they are written in both languages.
    pub(crate) fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Schedule => localized(locale, "スケジュール", "Schedule"),
            Self::Slack => "Slack",
            Self::Linear => "Linear",
            Self::Github => "GitHub",
            Self::Webhook => "Webhook",
            Self::Plugin => localized(locale, "プラグイン", "Plugin"),
        }
    }

    pub(crate) fn is_external(self) -> bool {
        self != Self::Schedule
    }

    /// The fields of the event a prompt may name, as the server fills them
    /// in (`{{issue.title}}` reads the issue the event carries).
    pub(crate) fn variables(self) -> &'static [&'static str] {
        match self {
            Self::Schedule | Self::Plugin => &[],
            Self::Slack => &["{{message}}", "{{author}}", "{{channel}}", "{{thread_url}}"],
            Self::Linear => &[
                "{{issue_key}}",
                "{{issue.title}}",
                "{{issue.description}}",
                "{{issue.url}}",
            ],
            Self::Github => &[
                "{{pr.number}}",
                "{{pr.title}}",
                "{{check.name}}",
                "{{pr.url}}",
            ],
            Self::Webhook => &["{{payload.title}}", "{{payload.url}}", "{{payload.level}}"],
        }
    }
}

/// A Slack channel as people write it: `#eng-requests`.
pub(crate) fn channel_name(channel: &str) -> String {
    let channel = channel.trim();
    if channel.is_empty() || channel.starts_with('#') {
        channel.to_owned()
    } else {
        format!("#{channel}")
    }
}

/// What an external trigger listens for, as the row's second line opens:
/// "Slack · #eng-requests で @chro". `None` for a schedule, whose line names
/// its schedule instead.
pub(crate) fn trigger_summary(trigger: &AutomationTrigger, locale: Locale) -> Option<String> {
    let ja = locale == Locale::Ja;
    if let Some(p) = trigger.as_plugin() {
        let event =
            p.event
                .as_deref()
                .unwrap_or(localized(locale, "すべてのイベント", "All events"));
        return Some(format!("{} · {event}", p.plugin));
    }
    let summary = match trigger {
        AutomationTrigger::Schedule | AutomationTrigger::Manual => return None,
        AutomationTrigger::SlackMention {
            channel, mention, ..
        } => {
            let channel = channel_name(channel);
            match (mention.as_deref().filter(|m| !m.trim().is_empty()), ja) {
                (Some(mention), true) => format!("Slack · {channel} で {mention}"),
                (Some(mention), false) => format!("Slack · {mention} in {channel}"),
                (None, true) => format!("Slack · {channel} の投稿"),
                (None, false) => format!("Slack · posts in {channel}"),
            }
        }
        AutomationTrigger::LinearAssigned {
            team,
            assignee,
            label,
        } => {
            let mut summary = if ja {
                format!("Linear · {team} で {assignee} に割り当て")
            } else {
                format!("Linear · assigned to {assignee} in {team}")
            };
            if let Some(label) = label.as_deref().filter(|label| !label.trim().is_empty()) {
                summary.push_str(&if ja {
                    format!(" · ラベル {label}")
                } else {
                    format!(" · label {label}")
                });
            }
            summary
        }
        AutomationTrigger::GithubEvent { event, .. } => {
            format!("GitHub · {}", github_event_label(event, locale))
        }
        // An automation's own key is a random id, nothing to read.
        AutomationTrigger::Webhook { key_id, .. }
            if key_id.starts_with(super::draft::DEDICATED_KEY_PREFIX) =>
        {
            "Webhook".to_owned()
        }
        AutomationTrigger::Webhook { key_id, .. } => format!("Webhook · {key_id}"),
        AutomationTrigger::Other(kind) => kind.clone(),
        AutomationTrigger::Unknown(_) => trigger.as_str().to_owned(),
    };
    Some(summary)
}

/// "PR のチェック失敗時" / "ラベル「ready」付与時".
pub(crate) fn github_event_label(event: &GithubAutomationEvent, locale: Locale) -> String {
    match (event, locale) {
        (GithubAutomationEvent::PrCheckFailed, Locale::Ja) => "PR のチェック失敗時".to_owned(),
        (GithubAutomationEvent::PrCheckFailed, Locale::En) => "A PR check fails".to_owned(),
        (GithubAutomationEvent::LabelAdded { label }, Locale::Ja) if label.is_empty() => {
            "ラベル付与時".to_owned()
        }
        (GithubAutomationEvent::LabelAdded { label }, Locale::En) if label.is_empty() => {
            "A label is added".to_owned()
        }
        (GithubAutomationEvent::LabelAdded { label }, Locale::Ja) => {
            format!("ラベル「{label}」付与時")
        }
        (GithubAutomationEvent::LabelAdded { label }, Locale::En) => {
            format!("Label “{label}” is added")
        }
    }
}

/// How an intake that did not run as asked reads in the status column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IntakeTone {
    /// Waiting on the owner: an amber dot.
    Attention,
    /// Stopped by a safety limit: the failure dot.
    Stopped,
    /// Turned down by the owner: no dot colour of its own.
    Quiet,
}

/// The status column's word for an intake's status, when it overrides the
/// run's outcome. An admitted intake reads as its outcome.
pub(crate) fn intake_status_label(
    status: IntakeStatus,
    locale: Locale,
) -> Option<(IntakeTone, &'static str)> {
    Some(match status {
        IntakeStatus::Admitted => return None,
        IntakeStatus::AccessPending => (
            IntakeTone::Attention,
            localized(locale, "承認待ち", "Needs approval"),
        ),
        IntakeStatus::Denied => (IntakeTone::Quiet, localized(locale, "却下済み", "Declined")),
        IntakeStatus::RateLimited => (
            IntakeTone::Stopped,
            localized(
                locale,
                "1 時間あたりの上限に達したため停止",
                "Stopped at hourly limit",
            ),
        ),
        IntakeStatus::MinuteLimit => (
            IntakeTone::Stopped,
            localized(locale, "制限時間に達したため停止", "Stopped at time limit"),
        ),
        IntakeStatus::TurnLimit => (
            IntakeTone::Stopped,
            localized(
                locale,
                "ターン数の上限に達したため停止",
                "Stopped at turn limit",
            ),
        ),
    })
}

/// The quiet line above a turn an external event started:
/// "Slack #eng-requests · 田中 由紀 からのメンションで開始".
pub(crate) fn origin_line(origin: &AutomationOrigin, locale: Locale) -> String {
    let author = origin.author.trim();
    let channel = origin.channel.trim();
    let ja = locale == Locale::Ja;
    match (&origin.trigger, ja) {
        (AutomationTrigger::SlackMention { .. }, true) => {
            format!(
                "Slack {} · {author} からのメンションで開始",
                channel_name(channel)
            )
        }
        (AutomationTrigger::SlackMention { .. }, false) => {
            format!(
                "Started from {author}’s mention in Slack {}",
                channel_name(channel)
            )
        }
        (AutomationTrigger::LinearAssigned { .. }, true) => {
            format!("Linear {channel} · {author} による割り当てで開始")
        }
        (AutomationTrigger::LinearAssigned { .. }, false) => {
            format!("Started from {author}’s assignment in Linear {channel}")
        }
        (AutomationTrigger::GithubEvent { event, .. }, true) => {
            let label = github_event_label(event, locale);
            let label = label.trim_end_matches('時');
            // "の PR の…" but "のラベル…": a space only before Latin text.
            let gap = if label.starts_with(|c: char| c.is_ascii()) {
                " "
            } else {
                ""
            };
            format!("GitHub {channel} · {author} の{gap}{label}で開始")
        }
        (AutomationTrigger::GithubEvent { event, .. }, false) => format!(
            "Started when {} on GitHub {channel} ({author})",
            github_event_label(event, locale).to_lowercase()
        ),
        (_, true) => format!("Webhook {channel} · {author} からの通知で開始"),
        (_, false) => format!("Started from Webhook {channel} ({author})"),
    }
}

/// The link after the origin line, when the event has a thread to open.
pub(crate) fn origin_link(origin: &AutomationOrigin, locale: Locale) -> Option<&'static str> {
    if origin.thread_url.trim().is_empty() {
        return None;
    }
    Some(match origin.trigger {
        AutomationTrigger::SlackMention { .. } => {
            localized(locale, "スレッドを開く", "Open thread")
        }
        _ => localized(locale, "開く", "Open"),
    })
}

/// The prompt with `variable` in place of the selection, and the caret
/// after it. A selection that does not fall on character boundaries (a
/// stale one) inserts at the end.
pub(crate) fn insert_variable(
    content: &str,
    selection: std::ops::Range<usize>,
    variable: &str,
) -> (String, usize) {
    let valid = selection.start <= selection.end
        && selection.end <= content.len()
        && content.is_char_boundary(selection.start)
        && content.is_char_boundary(selection.end);
    let selection = if valid {
        selection
    } else {
        content.len()..content.len()
    };
    let mut text = String::with_capacity(content.len() + variable.len());
    text.push_str(&content[..selection.start]);
    text.push_str(variable);
    text.push_str(&content[selection.end..]);
    (text, selection.start + variable.len())
}

/// The webhook route an automation receives on, relative to the server.
pub(crate) fn webhook_path(id: Option<backend_protocol::AutomationId>) -> String {
    match id {
        Some(id) => format!("/rpc/automations/{id}/webhook"),
        None => "/rpc/automations/<id>/webhook".to_owned(),
    }
}

pub(crate) fn plugin_webhook_path(id: Option<backend_protocol::AutomationId>) -> String {
    let id = id.map_or_else(|| "<id>".to_owned(), |id| id.to_string());
    format!("/rpc/automations/{id}/plugin-webhook")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(trigger: AutomationTrigger) -> AutomationOrigin {
        AutomationOrigin {
            trigger,
            author: "田中 由紀".into(),
            channel: "eng-requests".into(),
            thread_url: "https://slack.com/archives/C1/p1".into(),
            max_minutes: 30,
            max_turns: 40,
            require_approval_for_external_writes: true,
            status: IntakeStatus::Admitted,
        }
    }

    fn slack() -> AutomationTrigger {
        AutomationTrigger::SlackMention {
            workspace: "T1".into(),
            channel: "eng-requests".into(),
            mention: Some("@chro".into()),
            continue_thread: true,
        }
    }

    #[test]
    fn each_trigger_reads_as_what_it_listens_for() {
        let ja = Locale::Ja;
        assert_eq!(trigger_summary(&AutomationTrigger::Schedule, ja), None);
        assert_eq!(
            trigger_summary(&slack(), ja).unwrap(),
            "Slack · #eng-requests で @chro"
        );
        assert_eq!(
            trigger_summary(&slack(), Locale::En).unwrap(),
            "Slack · @chro in #eng-requests"
        );
        let linear = AutomationTrigger::LinearAssigned {
            team: "ENG".into(),
            assignee: "自分".into(),
            label: None,
        };
        assert_eq!(
            trigger_summary(&linear, ja).unwrap(),
            "Linear · ENG で 自分 に割り当て"
        );
        let github = AutomationTrigger::GithubEvent {
            repository: "acme/demo".into(),
            event: GithubAutomationEvent::PrCheckFailed,
        };
        assert_eq!(
            trigger_summary(&github, ja).unwrap(),
            "GitHub · PR のチェック失敗時"
        );
        let webhook = AutomationTrigger::Webhook {
            key_id: "sentry".into(),
            payload_pointer: String::new(),
        };
        assert_eq!(trigger_summary(&webhook, ja).unwrap(), "Webhook · sentry");
        let dedicated = AutomationTrigger::Webhook {
            key_id: "hook-0123456789abcdef0123456789abcdef".into(),
            payload_pointer: String::new(),
        };
        assert_eq!(trigger_summary(&dedicated, ja).unwrap(), "Webhook");
    }

    #[test]
    fn variables_name_fields_the_server_fills_in() {
        assert!(TriggerKind::Schedule.variables().is_empty());
        for kind in TriggerKind::CHOICES.into_iter().filter(|k| k.is_external()) {
            for variable in kind.variables() {
                let key = variable
                    .strip_prefix("{{")
                    .and_then(|rest| rest.strip_suffix("}}"))
                    .expect("braced");
                assert!(key.split('.').all(|part| !part.is_empty()
                    && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')));
            }
        }
        assert_eq!(TriggerKind::Slack.variables()[0], "{{message}}");
    }

    #[test]
    fn a_limit_or_a_pending_sender_overrides_the_outcome() {
        assert_eq!(
            intake_status_label(IntakeStatus::Admitted, Locale::Ja),
            None
        );
        assert_eq!(
            intake_status_label(IntakeStatus::AccessPending, Locale::Ja),
            Some((IntakeTone::Attention, "承認待ち"))
        );
        let minute = intake_status_label(IntakeStatus::MinuteLimit, Locale::Ja).unwrap();
        let turn = intake_status_label(IntakeStatus::TurnLimit, Locale::Ja).unwrap();
        assert_eq!(minute.0, IntakeTone::Stopped);
        assert_ne!(minute.1, turn.1, "the two limits read apart");
    }

    #[test]
    fn a_variable_replaces_the_selection_and_the_caret_follows_it() {
        assert_eq!(
            insert_variable("対応して", 0..0, "{{message}}"),
            ("{{message}}対応して".to_owned(), 11)
        );
        let text = "の依頼に対応";
        assert_eq!(
            insert_variable(text, 3..text.len(), "{{author}}"),
            ("の{{author}}".to_owned(), 13)
        );
        assert_eq!(
            insert_variable("あ", 1..1, "{{x}}"),
            ("あ{{x}}".to_owned(), 8),
            "inside a character: at the end"
        );
    }

    #[test]
    fn the_origin_line_names_the_channel_and_the_sender() {
        let origin = origin(slack());
        assert_eq!(
            origin_line(&origin, Locale::Ja),
            "Slack #eng-requests · 田中 由紀 からのメンションで開始"
        );
        assert_eq!(origin_link(&origin, Locale::Ja), Some("スレッドを開く"));
        let github = AutomationOrigin {
            trigger: AutomationTrigger::GithubEvent {
                repository: "acme/demo".into(),
                event: GithubAutomationEvent::PrCheckFailed,
            },
            channel: "acme/demo".into(),
            author: "alice".into(),
            ..origin.clone()
        };
        assert_eq!(
            origin_line(&github, Locale::Ja),
            "GitHub acme/demo · alice の PR のチェック失敗で開始"
        );
        let mut quiet = origin.clone();
        quiet.thread_url.clear();
        assert_eq!(origin_link(&quiet, Locale::Ja), None);
    }
}
