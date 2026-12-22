//! A registered skill's `SKILL.md`, read only. A conversation opens it from a
//! prompt that names the skill; Back returns to the conversation where it was.
//! The instructions are read when the screen opens, never before.
use crate::screens::dock::Panels;
use crate::screens::editor::editor_status;
use crate::screens::session::markdown::{markdown, MarkdownStyle};
use crate::services::skills::{self, SkillScope};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::{icon, nav_bar};
use gpui::{div, prelude::*, px, AnyElement, App, Context, IntoElement, Task, Window};
use server_contract::{SkillDocument, SkillSummary};
use std::rc::Rc;

pub struct SkillDocumentScreen {
    panels: Rc<Panels>,
    id: String,
    state: DocumentState,
    _load: Task<()>,
}

enum DocumentState {
    Loading,
    Loaded(SkillDocument),
    Failed(String),
}

impl SkillDocumentScreen {
    pub fn new(panels: Rc<Panels>, project_id: String, id: String, cx: &mut Context<Self>) -> Self {
        let (service, wanted) = (panels.skills.clone(), id.clone());
        let load = cx.spawn(async move |this, cx| {
            let read = service.document(&project_id, &wanted).await;
            this.update(cx, |this, cx| {
                this.state = match read {
                    Ok(document) => DocumentState::Loaded(document),
                    Err(error) => DocumentState::Failed(refusal(&error)),
                };
                cx.notify();
            })
            .ok();
        });
        Self {
            panels,
            id,
            state: DocumentState::Loading,
            _load: load,
        }
    }

    fn body(&self, document: &SkillDocument, cx: &App) -> AnyElement {
        let p = cx.palette().clone();
        let summary = &document.summary;
        div()
            .id("skill-document")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .px(px(16.))
                    .pt(px(8.))
                    .pb(px(32.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .child(icon("book-open", 14., p.t300))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_style(TextStyle::new(12.5).mono())
                                    .text_color(p.t300)
                                    .child(shown_path(summary)),
                            )
                            .child(badge("Read only", cx))
                            .child(badge(skills::scope(summary).label(), cx)),
                    )
                    .when(!summary.description.is_empty(), |column| {
                        column.child(
                            div()
                                .text_style(TextStyle::new(14.).line_height(1.6))
                                .text_color(p.t300)
                                .child(summary.description.clone()),
                        )
                    })
                    .child(div().h(px(1.)).w_full().bg(p.border))
                    .child(markdown(
                        format!("skill-{}", summary.id),
                        &document.body,
                        MarkdownStyle::new(15., p.fg),
                        cx,
                    ))
                    .when(document.truncated, |column| {
                        column.child(
                            div()
                                .text_style(TextStyle::new(12.5))
                                .text_color(p.t300)
                                .child("Showing the beginning of this file. Open it on the desktop to read the rest."),
                        )
                    }),
            )
            .into_any_element()
    }
}

/// The file as the person knows it: `~/…` for the user's skills, the
/// checkout's path for the project's.
fn shown_path(skill: &SkillSummary) -> String {
    if skills::scope(skill) == SkillScope::User && !skill.source_path.starts_with('/') {
        format!("~/{}", skill.source_path)
    } else {
        skill.source_path.clone()
    }
}

/// The title before the document arrives: the package folder the id names.
fn title_of(id: &str) -> String {
    let package = id.rsplit([':', '/']).next().unwrap_or(id);
    format!("{package}/SKILL.md")
}

/// What the screen says when the desktop does not hand the document over.
fn refusal(error: &crate::api::ApiError) -> String {
    use server_contract::operator::ErrorCode;
    if error.code.as_str() == "forbidden" {
        "Update Chro on the desktop to read skills on iPhone.".to_owned()
    } else if error.is(ErrorCode::NotFound) {
        "This skill is no longer registered on the desktop.".to_owned()
    } else {
        error.message.clone()
    }
}

/// A status badge: outlined, like the Skills screen's scope and provider.
fn badge(text: &'static str, cx: &App) -> impl IntoElement {
    let p = cx.palette();
    div()
        .flex_none()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .border_1()
        .border_color(p.border)
        .text_style(TextStyle::new(11.))
        .text_color(p.fg)
        .child(text)
}

impl Render for SkillDocumentScreen {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let panels = self.panels.clone();
        let title = match &self.state {
            DocumentState::Loaded(document) => skills::package_label(&document.summary),
            _ => title_of(&self.id),
        };
        let bar = nav_bar(
            title,
            Some(Box::new(move |_, cx| panels.back(cx))),
            None,
            cx,
        );
        let body = match &self.state {
            DocumentState::Loading => editor_status("Loading skill…", false, cx).into_any_element(),
            DocumentState::Failed(message) => {
                editor_status(message.clone(), true, cx).into_any_element()
            }
            DocumentState::Loaded(document) => self.body(document, cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .child(bar)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{ApiCode, ApiError};
    use server_contract::operator::ErrorCode;

    #[test]
    fn titles_and_refusals_read_plainly() {
        assert_eq!(
            title_of("user:.agents/skills:demo-review"),
            "demo-review/SKILL.md"
        );
        assert_eq!(
            title_of("workspace:.claude/skills:group/設計"),
            "設計/SKILL.md"
        );
        let old_desktop = ApiError {
            code: ApiCode::parse("forbidden"),
            message: "this endpoint is not available to paired devices".into(),
            git: None,
        };
        assert!(refusal(&old_desktop).starts_with("Update Chro"));
        assert!(refusal(&ApiError::new(ErrorCode::NotFound, "not found"))
            .contains("no longer registered"));
    }
}
