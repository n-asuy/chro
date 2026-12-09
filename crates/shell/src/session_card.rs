//! Stateless session summary cards shared by inbox, edge and session lists.
//! Callers own activation, focus and data loading; slots carry their controls.
use crate::{icons, palette as p, session_icons};
use gpui::prelude::*;
use gpui::{div, px, AnyElement, Div, FontWeight};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionCardStatus {
    Waiting,
    Running,
    Completed,
    Failed,
}
impl SessionCardStatus {
    pub fn needs_user(self) -> bool {
        self != Self::Running
    }
    pub fn needs_answer(self) -> bool {
        matches!(self, Self::Waiting | Self::Failed)
    }
}

/// Presentation data, independent of a task wire type or an inbox pager.
/// Labels are localized by the caller. Unknown icon names use the chat glyph.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionSummary {
    pub title: String,
    pub icon_name: Option<String>,
    pub executor: Option<String>,
    pub status: Option<SessionCardStatus>,
    pub status_label: Option<String>,
    pub project_name: Option<String>,
    pub preview: Option<String>,
    pub branch: Option<String>,
    pub target_branch: Option<String>,
    pub diff_stats: (usize, usize),
    /// For a session an automation runs in: which automation, and which of
    /// its runs the card shows.
    pub automation_line: Option<String>,
}
impl SessionSummary {
    fn metadata(&self) -> String {
        [self.status_label.as_deref(), self.project_name.as_deref()]
            .into_iter()
            .flatten()
            .filter(|label| !label.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

/// A diff count as the card and its panel show it: `1,234`.
pub fn diff_count(count: usize) -> String {
    let digits = count.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// `+additions` and `-deletions`, grouped.
pub fn diff_stat_labels((additions, deletions): (usize, usize)) -> (String, String) {
    (
        format!("+{}", diff_count(additions)),
        format!("-{}", diff_count(deletions)),
    )
}

/// The branch a session is on and the one it merges into, as one label.
pub fn branch_label(branch: Option<&str>, target: Option<&str>) -> String {
    [branch, target]
        .into_iter()
        .flatten()
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionCardVariant {
    Regular,
    Compact,
}

/// Override the automatic icon (for example with a picker button or unread
/// marker) and add caller-owned pager, close or list actions after the title.
#[derive(Default)]
pub struct SessionCardSlots {
    pub leading: Option<AnyElement>,
    pub trailing: Option<AnyElement>,
}

/// Render a summary card without a shell entity, window, inbox or backend.
/// The returned Div can be given an id, click/hover handlers and decoration.
pub fn render(
    summary: &SessionSummary,
    variant: SessionCardVariant,
    slots: SessionCardSlots,
) -> Div {
    let compact = variant == SessionCardVariant::Compact;
    let icon_size = if compact { 16.0 } else { 20.0 };
    let leading = slots.leading.unwrap_or_else(|| {
        session_icons::render(summary.icon_name.as_deref(), icon_size, p::muted())
            .into_any_element()
    });
    let metadata = summary.metadata();
    let mut card = div()
        .pixel_snap_border()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(0.0))
        .child(
            div()
                .pixel_snap_border()
                .flex()
                .items_center()
                .gap(px(6.0))
                .min_h(px(if compact { 24.0 } else { 30.0 }))
                .child(leading)
                .child(
                    div()
                        .pixel_snap_border()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .pixel_snap_clip()
                        .text_size(px(14.0))
                        .line_height(px(21.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(compact, |title| title.letter_spacing(px(-0.2)))
                        .child(summary.title.clone()),
                )
                .when_some(slots.trailing, |row, actions| row.child(actions)),
        );
    if !metadata.is_empty() || summary.status.is_some() || summary.executor.is_some() {
        let mut mark = div()
            .pixel_snap_border()
            .relative()
            .size(px(18.0))
            .flex_none()
            .when_some(
                if compact {
                    icons::agent_logo_at_device_scale(summary.executor.as_deref(), 13.0, p::muted())
                } else {
                    icons::agent_logo(summary.executor.as_deref(), 13.0, p::muted())
                },
                |mark, logo| {
                    mark.child(
                        div()
                            .pixel_snap_border()
                            .absolute()
                            .top(px(1.0))
                            .left(px(1.0))
                            .child(logo),
                    )
                },
            );
        if let Some(status) = summary.status {
            mark = mark.child(
                div()
                    .pixel_snap_border()
                    .absolute()
                    .bottom(px(-2.0))
                    .right(px(-2.0))
                    .size(px(8.5))
                    .rounded_full()
                    .bg(if status.needs_answer() {
                        p::warning()
                    } else if status == SessionCardStatus::Running {
                        p::blue()
                    } else {
                        p::added()
                    })
                    .shadow(vec![gpui::BoxShadow {
                        color: if compact { p::card_bg() } else { p::canvas() }.into(),
                        offset: gpui::point(px(0.0), px(0.0)),
                        blur_radius: px(0.0),
                        spread_radius: px(1.5),
                        inset: false,
                    }]),
            );
        }
        card = card.child(
            div()
                .pixel_snap_border()
                .flex()
                .items_center()
                .gap(px(if compact { 8.0 } else { 7.0 }))
                .when(compact, |row| row.mt(px(8.0)))
                .min_h(px(if compact { 18.0 } else { 22.0 }))
                .text_size(px(12.0))
                .line_height(px(18.0))
                .text_color(if compact { p::quiet_text() } else { p::muted() })
                .when(compact, |row| row.child(mark))
                .when_some(
                    (!compact)
                        .then(|| icons::agent_logo(summary.executor.as_deref(), 13.0, p::muted()))
                        .flatten(),
                    |row, logo| row.child(logo),
                )
                .when_some(summary.status.filter(|_| !compact), |row, status| {
                    row.child(div().pixel_snap_border().size(px(7.0)).rounded_full().bg(
                        if status.needs_answer() {
                            p::warning()
                        } else if status == SessionCardStatus::Running {
                            p::blue()
                        } else {
                            p::added()
                        },
                    ))
                })
                .child(
                    div()
                        .pixel_snap_border()
                        .min_w_0()
                        .truncate()
                        .pixel_snap_clip()
                        .child(metadata),
                ),
        );
    }
    if let Some(line) = &summary.automation_line {
        // Laid out like the status line above it: an 18px glyph slot, then text.
        card = card.child(
            div()
                .pixel_snap_border()
                .mt(px(4.0))
                .h(px(18.0))
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(8.0))
                .text_size(px(11.5))
                .text_color(p::quiet_text())
                .child(
                    div()
                        .pixel_snap_border()
                        .size(px(18.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .child(div().ml(px(1.0)).child(icons::icon(
                            "calendar-check",
                            13.0,
                            p::quiet_text(),
                        ))),
                )
                .child(
                    div()
                        .pixel_snap_border()
                        .min_w_0()
                        .truncate()
                        .pixel_snap_clip()
                        .child(line.clone()),
                ),
        );
    }
    card.when_some(summary.preview.as_ref(), |card, preview| {
        card.child(
            div()
                .pixel_snap_border()
                .min_w_0()
                .truncate()
                .pixel_snap_clip()
                .text_size(px(if compact { 11.0 } else { 12.0 }))
                .text_color(p::muted())
                .child(preview.clone()),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_metadata_has_no_separator_for_missing_or_blank_labels() {
        let mut summary = SessionSummary::default();
        assert_eq!(summary.metadata(), "");
        summary.project_name = Some("Project".into());
        assert_eq!(summary.metadata(), "Project");
        summary.status_label = Some("   ".into());
        assert_eq!(summary.metadata(), "Project");
        summary.status_label = Some("Waiting".into());
        assert_eq!(summary.metadata(), "Waiting · Project");
        summary.project_name = None;
        assert_eq!(summary.metadata(), "Waiting");
    }

    #[test]
    fn diff_counts_group_thousands_and_use_plain_signs() {
        assert_eq!(diff_count(0), "0");
        assert_eq!(diff_count(999), "999");
        assert_eq!(diff_count(1_234), "1,234");
        assert_eq!(diff_count(1_234_567), "1,234,567");
        assert_eq!(
            diff_stat_labels((19, 2_000)),
            ("+19".to_owned(), "-2,000".to_owned())
        );
    }

    #[test]
    fn branch_label_skips_what_is_missing() {
        assert_eq!(
            branch_label(Some("ch/task"), Some("main")),
            "ch/task · main"
        );
        assert_eq!(branch_label(Some("ch/task"), None), "ch/task");
        assert_eq!(branch_label(None, Some("main")), "main");
        assert_eq!(branch_label(Some(""), None), "");
    }

    #[test]
    fn summary_variants_need_no_shell_window_or_inbox_state() {
        let summary = SessionSummary {
            title: "Review".into(),
            icon_name: Some("future-icon".into()),
            status: Some(SessionCardStatus::Waiting),
            status_label: Some("Waiting".into()),
            project_name: Some("Project".into()),
            preview: Some("Ready for review".into()),
            branch: Some("feature".into()),
            target_branch: Some("main".into()),
            diff_stats: (3, 1),
            automation_line: Some("Automation · Weekdays 9:00 · Today 9:00 run".into()),
            ..Default::default()
        };
        for variant in [SessionCardVariant::Regular, SessionCardVariant::Compact] {
            let _ = render(&summary, variant, SessionCardSlots::default());
            let _ = render(
                &summary,
                variant,
                SessionCardSlots {
                    leading: Some(div().pixel_snap_border().into_any_element()),
                    trailing: Some(div().pixel_snap_border().into_any_element()),
                },
            );
        }
    }
}
