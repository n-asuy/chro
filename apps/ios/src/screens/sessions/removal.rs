//! Archive and delete with their confirmations (session-removal.tsx; SwiftUI
//! app: ChroServices/SessionRemoval.swift and Sessions/SessionRemovalDialogs.swift).
//!
//! Archive hides a session and keeps everything, so an idle one archives at
//! once and the toast offers undo; only a running one asks first, because
//! archiving stops it. Delete removes the conversation and the worktrees only
//! that session uses, keeps the branch, and always asks, saying what goes.
//! Once confirmed the session leaves the list at once and the delete runs on.
//! A change whose answer was lost may have taken effect, so the desktop is
//! read again before it is reported as a failure.
use super::store::Workspace;
use crate::api::ApiError;
use crate::services::sessions::{
    is_outcome_unknown, SessionDeletePlan, SessionSummary, SessionsService, ARCHIVED_STATUS,
    RESTORED_STATUS,
};
use crate::shell::ToastAction;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::menu::NATURAL_LINE_HEIGHT;
use crate::ui::{sheet_header, BigButton};
use gpui::{
    div, prelude::*, px, AnyView, App, Context, Entity, IntoElement, Task, WeakEntity, Window,
};
use std::rc::Rc;
use std::time::Duration;

pub mod text {
    pub const ARCHIVED: &str = "Archived";
    pub const UNDO: &str = "Undo";
    pub const ARCHIVE_FAILED: &str = "Could not archive";
    pub const ARCHIVE_RUNNING_TITLE: &str = "Archive a running session?";
    pub const STOP_AND_ARCHIVE: &str = "Stop and archive";
    pub const DELETE: &str = "Delete";
    pub const CANCEL: &str = "Cancel";
    pub const RESTORE: &str = "Restore";
    pub const RESTORE_FAILED: &str = "Failed to restore session";

    pub fn archive_running_description(title: &str) -> String {
        format!("\u{201C}{title}\u{201D} will be stopped, then archived.")
    }

    pub fn delete_title(title: &str) -> String {
        format!("Delete \u{201C}{title}\u{201D}?")
    }

    pub fn deleted(title: &str) -> String {
        format!("Deleted \u{201C}{title}\u{201D}")
    }

    pub fn delete_failed(title: &str) -> String {
        format!("Could not delete \u{201C}{title}\u{201D}")
    }
}

/// describeSessionDelete: the confirmation's description, from what the delete removes.
pub fn delete_description(plan: &SessionDeletePlan) -> String {
    let mut text = String::from(if plan.worktrees.is_empty() {
        "This deletes the conversation. "
    } else {
        "This deletes the conversation and worktree. "
    });
    if !plan.worktrees.is_empty() {
        match plan.uncommitted_files {
            None => text.push_str("Could not check for uncommitted changes. "),
            Some(count) if count > 0 => text.push_str(&format!(
                "Uncommitted changes ({count} files) are lost too. "
            )),
            Some(_) => {}
        }
    }
    if plan.branch.as_deref().is_some_and(|b| !b.is_empty()) {
        text.push_str("The branch stays. ");
    }
    text.push_str("This cannot be undone.");
    text
}

/// The waits before each reading after a lost delete: the desktop keeps
/// deleting after the link drops, so a session still there is read again.
const REREAD_DELAYS: [Duration; 5] = [
    Duration::ZERO,
    Duration::from_secs(2),
    Duration::from_secs(2),
    Duration::from_secs(2),
    Duration::from_secs(2),
];

/// Runs a status change; when its answer is lost, one reading of the status
/// says whether it took effect. Returns why it failed.
async fn settle(
    sessions: &SessionsService,
    session_id: &str,
    is_done: impl Fn(&str) -> bool,
    change: impl std::future::Future<Output = Result<(), ApiError>>,
) -> Option<String> {
    match change.await {
        Ok(()) => None,
        Err(error) => {
            if is_outcome_unknown(&error) {
                if let Ok(Some(status)) = sessions.status(session_id).await {
                    if is_done(&status) {
                        return None;
                    }
                }
            }
            Some(error.message)
        }
    }
}

impl Workspace {
    pub fn archive(&self, session: SessionSummary, cx: &mut Context<Self>) {
        if session.is_running {
            let view = ConfirmSheet::stop_and_archive(cx.entity().downgrade(), session, cx);
            self.shell
                .sheets
                .update(cx, |sheets, cx| sheets.present(view, false, cx));
        } else {
            self.archive_now(session, cx);
        }
    }

    fn archive_now(&self, session: SessionSummary, cx: &mut Context<Self>) {
        let sessions = self.services.sessions.clone();
        cx.spawn(async move |this, cx| {
            let failure = settle(
                &sessions,
                &session.id,
                |status| status == ARCHIVED_STATUS,
                sessions.archive(&session.id, session.is_running),
            )
            .await;
            this.update(cx, |this, cx| match failure {
                Some(reason) => this.toast(text::ARCHIVE_FAILED, Some(reason), cx),
                None => {
                    let workspace = cx.entity().downgrade();
                    let undo = session.clone();
                    let action = ToastAction {
                        title: text::UNDO.into(),
                        perform: Rc::new(move |_, cx| {
                            workspace
                                .update(cx, |this, cx| {
                                    this.restore(undo.id.clone(), undo.status.clone(), cx)
                                        .detach()
                                })
                                .ok();
                        }),
                    };
                    // Undo stays up for the desktop's 8 seconds.
                    this.toast_with_action(text::ARCHIVED, action, Duration::from_secs(8), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Takes a session out of the archive with `status`; true when it left.
    pub fn restore(
        &self,
        session_id: String,
        status: String,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let sessions = self.services.sessions.clone();
        cx.spawn(async move |this, cx| {
            let failure = settle(
                &sessions,
                &session_id,
                |s| s != ARCHIVED_STATUS,
                sessions.restore(&session_id, &status),
            )
            .await;
            if let Some(reason) = &failure {
                this.update(cx, |this, cx| {
                    this.toast(text::RESTORE_FAILED, Some(reason.clone()), cx)
                })
                .ok();
            }
            failure.is_none()
        })
    }

    pub fn restore_from_archive(&self, session_id: String, cx: &mut Context<Self>) -> Task<bool> {
        self.restore(session_id, RESTORED_STATUS.to_owned(), cx)
    }

    /// Opens the delete confirmation at once; it fills in what goes when the plan arrives.
    pub fn ask_to_delete(&self, session: SessionSummary, cx: &mut Context<Self>) {
        let view = ConfirmSheet::delete(
            cx.entity().downgrade(),
            session,
            self.services.sessions.clone(),
            cx,
        );
        self.shell
            .sheets
            .update(cx, |sheets, cx| sheets.present(view, false, cx));
    }

    pub fn confirm_delete(&mut self, session: SessionSummary, cx: &mut Context<Self>) {
        if !self.begin_delete(&session, cx) {
            return;
        }
        let sessions = self.services.sessions.clone();
        cx.spawn(async move |this, cx| {
            let failure = match sessions.delete(&session.id).await {
                Ok(()) => None,
                Err(error) if is_outcome_unknown(&error) => {
                    let mut gone = false;
                    for delay in REREAD_DELAYS {
                        cx.background_executor().timer(delay).await;
                        if let Ok(None) = sessions.status(&session.id).await {
                            gone = true;
                            break;
                        }
                    }
                    (!gone).then_some(error.message)
                }
                Err(error) => Some(error.message),
            };
            this.update(cx, |this, cx| {
                this.end_delete(&session, failure.is_some(), cx);
                let title = session.display_title();
                match failure {
                    Some(reason) => this.toast(text::delete_failed(title), Some(reason), cx),
                    None => this.toast(text::deleted(title), None, cx),
                }
            })
            .ok();
        })
        .detach();
    }
}

/// What the delete confirmation knows about the delete.
#[derive(Clone, Debug, PartialEq)]
enum PlanReading {
    Loading,
    Ready(SessionDeletePlan),
    Unreadable(String),
}

enum Confirm {
    StopAndArchive,
    Delete(PlanReading),
}

/// The confirmations of archive and delete, as a sheet over the screen that asked.
pub struct ConfirmSheet {
    workspace: WeakEntity<Workspace>,
    session: SessionSummary,
    kind: Confirm,
    _plan: Option<Task<()>>,
}

impl ConfirmSheet {
    fn stop_and_archive(
        workspace: WeakEntity<Workspace>,
        session: SessionSummary,
        cx: &mut App,
    ) -> AnyView {
        cx.new(|_| Self {
            workspace,
            session,
            kind: Confirm::StopAndArchive,
            _plan: None,
        })
        .into()
    }

    fn delete(
        workspace: WeakEntity<Workspace>,
        session: SessionSummary,
        sessions: SessionsService,
        cx: &mut App,
    ) -> AnyView {
        let entity: Entity<Self> = cx.new(|cx: &mut Context<Self>| {
            let id = session.id.clone();
            let plan = cx.spawn(async move |this: WeakEntity<Self>, cx| {
                let reading = match sessions.delete_plan(&id).await {
                    Ok(plan) => PlanReading::Ready(plan),
                    Err(error) => PlanReading::Unreadable(error.message),
                };
                this.update(cx, |this, cx| {
                    this.kind = Confirm::Delete(reading);
                    cx.notify();
                })
                .ok();
            });
            Self {
                workspace,
                session,
                kind: Confirm::Delete(PlanReading::Loading),
                _plan: Some(plan),
            }
        });
        entity.into()
    }

    fn dismiss(&self, cx: &mut App) {
        if let Some(workspace) = self.workspace.upgrade() {
            let sheets = workspace.read(cx).shell.sheets.clone();
            sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
        }
    }
}

impl Render for ConfirmSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let title = self.session.display_title().to_owned();
        let (heading, description, action, enabled) = match &self.kind {
            Confirm::StopAndArchive => (
                text::ARCHIVE_RUNNING_TITLE.to_owned(),
                text::archive_running_description(&title),
                text::STOP_AND_ARCHIVE,
                true,
            ),
            Confirm::Delete(reading) => (
                text::delete_title(&title),
                match reading {
                    PlanReading::Loading => " ".to_owned(),
                    PlanReading::Ready(plan) => delete_description(plan),
                    PlanReading::Unreadable(reason) => reason.clone(),
                },
                text::DELETE,
                matches!(reading, PlanReading::Ready(_)),
            ),
        };
        let is_delete = matches!(self.kind, Confirm::Delete(_));
        let close = cx.listener(|this, _, _, cx| this.dismiss(cx));
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .flex()
            .flex_col()
            .child(sheet_header(heading, close, cx))
            .child(
                div()
                    .px(px(16.))
                    .pb(px(14.))
                    .text_style(TextStyle::new(14.).line_height(1.5))
                    .text_color(p.t300)
                    .child(description),
            )
            .child(
                div()
                    .px(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child({
                        let button = BigButton::new("confirm-remove", action).enabled(enabled);
                        let button = if is_delete {
                            button.destructive()
                        } else {
                            button
                        };
                        button.on_click(cx.listener(|this, _, _, cx| {
                            this.dismiss(cx);
                            let session = this.session.clone();
                            let stop = matches!(this.kind, Confirm::StopAndArchive);
                            this.workspace
                                .update(cx, |workspace, cx| {
                                    if stop {
                                        workspace.archive_now(session, cx);
                                    } else {
                                        workspace.confirm_delete(session, cx);
                                    }
                                })
                                .ok();
                        }))
                    })
                    .child(
                        BigButton::new("confirm-cancel", text::CANCEL)
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delete_description_says_what_goes() {
        let plan = |branch: Option<&str>, worktrees: usize, uncommitted: Option<usize>| {
            SessionDeletePlan {
                branch: branch.map(str::to_owned),
                worktrees: vec!["/w".into(); worktrees],
                uncommitted_files: uncommitted,
            }
        };
        assert_eq!(
            delete_description(&plan(None, 0, None)),
            "This deletes the conversation. This cannot be undone."
        );
        assert_eq!(
            delete_description(&plan(Some("chro/x"), 1, Some(3))),
            "This deletes the conversation and worktree. Uncommitted changes (3 files) are lost too. The branch stays. This cannot be undone."
        );
        assert_eq!(
            delete_description(&plan(Some(""), 1, None)),
            "This deletes the conversation and worktree. Could not check for uncommitted changes. This cannot be undone."
        );
    }
}
