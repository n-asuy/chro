//! The automations tab: every automation across projects, scheduled ones
//! and those waiting for an event (paused included) above completed
//! one-offs. A row opens the session it runs in; its menu runs, pauses,
//! edits or deletes it, copies a webhook's path, and for a sender's request
//! held for approval admits or declines it. Also the left panel's automations row and the delete
//! confirmation.

use backend_protocol::{Automation, AutomationId, AutomationSettings, ExecutorProfileId};

use gpui::{Div, Rgba, Stateful};

use super::super::*;
use crate::automations::format::OutcomeTone;
use crate::automations::intake::{localized, webhook_path, TriggerKind};
use crate::automations::list::{
    automation_last_result, automation_list_entries, automation_next_label, automation_row_state,
    automation_session_id, automation_subtitle, AutomationListEntry, AutomationRowState,
};

const ROW_MENU_WIDTH: f32 = 176.0;
const ROW_MENU_HEIGHT: f32 = 150.0;
/// The two decisions a held request adds above the menu's actions.
const ROW_MENU_ACCESS_HEIGHT: f32 = 70.0;
/// A webhook's menu adds copying its path.
const ROW_MENU_ITEM_HEIGHT: f32 = 28.0;
/// The tab's reading column.
const PANEL_MAX_WIDTH: f32 = 720.0;
const PANEL_PADDING_Y: f32 = 22.0;

/// The tab's virtual list: its rows for one revision of the automation
/// list, and the list state that keeps the scroll position across them.
/// Item 0 is the tab's header; item `n + 1` is `entries[n]`.
pub(super) struct AutomationTabList {
    revision: u64,
    entries: Rc<[AutomationListEntry]>,
    state: ListState,
}

impl AutomationTabList {
    fn new(revision: u64, entries: Rc<[AutomationListEntry]>) -> Self {
        let state = ListState::new(entries.len() + 1, ListAlignment::Top, px(200.0));
        Self {
            revision,
            entries,
            state,
        }
    }

    /// Take the rows of a newer revision. Rows are added or dropped at the
    /// end and every row is measured again, so the scroll position holds
    /// instead of jumping to the top.
    fn update(&mut self, revision: u64, entries: Rc<[AutomationListEntry]>) {
        let old = self.state.item_count();
        let new = entries.len() + 1;
        if new > old {
            self.state.splice(old..old, new - old);
        } else if new < old {
            self.state.splice(new..old, 0);
        }
        self.state.remeasure();
        self.revision = revision;
        self.entries = entries;
    }
}

impl ChroShell {
    /// The agent an automation runs with, as the composer's picker names it.
    pub(in crate::shell) fn automation_agent_label(
        &self,
        profile: Option<&ExecutorProfileId>,
    ) -> String {
        match profile {
            Some(profile) => self.executor_option_label(profile.executor).to_owned(),
            None => self.text(T::AutomationAgentDefault).to_owned(),
        }
    }

    /// The project's name; scratch chats read as the Chats section.
    pub(in crate::shell) fn automation_project_label(
        &self,
        automation: &Automation,
        cx: &App,
    ) -> String {
        let general = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .any(|project| project.id == automation.project_id && project.is_general);
        if general {
            self.text(T::ChatsSection).to_owned()
        } else {
            automation.project_name.clone()
        }
    }

    /// The automations row in the left panel, under the inbox.
    pub(in crate::shell) fn automations_nav_row(&self, cx: &mut Context<Self>) -> AnyElement {
        const ID: &str = "automations-nav";
        let count = self.automations.store.enabled_count();
        let focused = self.automations_tab_focused();
        sidebar_nav_row(
            ID,
            focused,
            false,
            icon(
                "calendar-check",
                16.0,
                if focused { p::text() } else { p::icon_fg() },
            )
            .group_hover(ID, |style| style.text_color(p::text())),
            self.text(T::AutomationsTitle),
            (count > 0).then(|| sidebar_nav_count(count)),
        )
        .on_click(cx.surface_listener(|shell, _event, _window, cx| shell.open_automations(cx)))
        .into_any_element()
    }

    pub(in crate::shell) fn automations_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let store = &self.automations.store;
        if !store.loaded() || store.automations().is_empty() {
            let mut body = div()
                .flex()
                .flex_col()
                .child(self.automations_panel_header(cx));
            body = if !store.loaded() {
                body.child(crate::icons::loading_dot(12.0, p::muted()))
            } else {
                body.child(
                    div()
                        .py(px(24.0))
                        .text_size(px(13.0))
                        .line_height(px(21.0))
                        .text_color(p::quiet_text())
                        .child(if store.error().is_some() {
                            self.text(T::AutomationsLoadFailed)
                        } else {
                            self.text(T::AutomationsEmpty)
                        }),
                )
            };
            return div()
                .id("automations-panel")
                .size_full()
                .overflow_y_scroll()
                .bg(p::canvas())
                .child(
                    div()
                        .mx_auto()
                        .w_full()
                        .max_w(px(PANEL_MAX_WIDTH))
                        .px(px(16.0))
                        .py(px(PANEL_PADDING_Y))
                        .child(body),
                )
                .into_any_element();
        }
        let (entries, state) = self.automations_tab_list();
        let shell = cx.weak_entity();
        div()
            .id("automations-panel")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(p::canvas())
            .child(
                list(state.clone(), move |index, _window, cx| {
                    shell
                        .update(cx, |shell, cx| {
                            let item = match index.checked_sub(1) {
                                None => shell
                                    .automations_panel_header(cx)
                                    .pt(px(PANEL_PADDING_Y))
                                    .into_any_element(),
                                Some(entry) => match entries.get(entry) {
                                    Some(entry) => shell.automations_panel_entry(*entry, cx),
                                    None => div().into_any_element(),
                                },
                            };
                            div()
                                .w_full()
                                .flex()
                                .justify_center()
                                .child(
                                    div()
                                        .w_full()
                                        .max_w(px(PANEL_MAX_WIDTH))
                                        .px(px(16.0))
                                        .child(item),
                                )
                                .into_any_element()
                        })
                        .unwrap_or_else(|_| div().into_any_element())
                })
                .size_full()
                .pb(px(PANEL_PADDING_Y)),
            )
            .child(
                crate::shell::render::list_scrollbar("automations-panel-scrollbar", state)
                    .auto_hide(Duration::from_millis(600)),
            )
            .into_any_element()
    }

    /// The tab's rows for the current list, derived once per revision.
    fn automations_tab_list(&self) -> (Rc<[AutomationListEntry]>, ListState) {
        let store = &self.automations.store;
        let revision = store.revision();
        let mut slot = self.automations.tab_list.borrow_mut();
        let fresh = slot.as_ref().is_some_and(|list| list.revision == revision);
        if !fresh {
            let entries: Rc<[AutomationListEntry]> =
                automation_list_entries(store.automations()).into();
            match slot.as_mut() {
                Some(list) => list.update(revision, entries),
                None => *slot = Some(AutomationTabList::new(revision, entries)),
            }
        }
        let list = slot.as_ref().expect("derived above");
        (list.entries.clone(), list.state.clone())
    }

    /// A group heading or an automation's row.
    fn automations_panel_entry(
        &self,
        entry: AutomationListEntry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match entry {
            AutomationListEntry::Group(label) => div()
                .pt(px(14.0))
                .pb(px(4.0))
                .text_size(px(11.5))
                .text_color(p::muted())
                .child(self.text(label))
                .into_any_element(),
            AutomationListEntry::Automation(index) => {
                let store = &self.automations.store;
                match store.automations().get(index) {
                    Some(automation) => {
                        self.automation_row(automation, store.settings_at(index), cx)
                    }
                    None => div().into_any_element(),
                }
            }
        }
    }

    /// The tab's title, its New button and, when the last refresh failed
    /// while rows are shown, that it did.
    fn automations_panel_header(&self, cx: &mut Context<Self>) -> Div {
        let store = &self.automations.store;
        let title = div()
            .mb(px(14.0))
            .flex()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .text_size(px(17.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(p::text())
                    .child(self.text(T::AutomationsTitle)),
            )
            .child(
                div()
                    .id("automations-new")
                    .flex_none()
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(11.0))
                    .rounded(px(7.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::canvas())
                    .shadow_sm()
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .text_color(p::text())
                    .hover(|style| style.bg(p::hover()))
                    .on_click(cx.surface_listener(|shell, _event, window, cx| {
                        shell.open_automation_create(None, window, cx)
                    }))
                    .child(icon("plus", 12.0, p::text()))
                    .child(self.text(T::AutomationsNew)),
            );
        let refresh_failed =
            store.error().is_some() && store.loaded() && !store.automations().is_empty();
        div()
            .flex()
            .flex_col()
            .child(title)
            .when(refresh_failed, |header| {
                header.child(
                    div()
                        .mb(px(8.0))
                        .text_size(px(12.0))
                        .text_color(p::quiet_text())
                        .child(self.text(T::AutomationsLoadFailed)),
                )
            })
    }

    fn automation_row(
        &self,
        automation: &Automation,
        settings: Option<&AutomationSettings>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let now = self.utc_now();
        let context = self.automation_context(&automation.timezone);
        let state = automation_row_state(automation);
        let id = automation.id;
        let menu_open = self
            .automations
            .row_menu
            .is_some_and(|(open, _)| open == id);
        let dim = state != AutomationRowState::Scheduled;
        let kind = settings
            .and_then(|settings| TriggerKind::of(&settings.trigger))
            .unwrap_or(TriggerKind::Schedule);
        let leading = match state {
            AutomationRowState::Paused => icon("pause", 14.0, p::muted()).into_any_element(),
            AutomationRowState::Completed => {
                icon("calendar-check", 14.0, p::muted()).into_any_element()
            }
            AutomationRowState::Scheduled => super::trigger_icon(kind, 14.0),
        };
        let subtitle = automation_subtitle(
            automation,
            settings,
            &context,
            &self.automation_project_label(automation, cx),
            &self.automation_agent_label(automation.executor_profile.as_ref()),
        );
        let origin = automation
            .last_run
            .as_ref()
            .and_then(|run| self.automations.store.origin(run.id));
        let held = self.pending_automation_access(id).is_some();
        let result = match automation_last_result(automation, origin, now, &context) {
            Some((tone, label)) => div()
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_none()
                        .size(px(7.0))
                        .rounded_full()
                        .bg(outcome_dot(tone)),
                )
                .child(div().min_w_0().ellipsize().child(label)),
            None => div()
                .min_w_0()
                .ellipsize()
                .text_color(p::muted())
                .child(self.text(T::AutomationNeverRun)),
        };
        div()
            .id(SharedString::from(format!("automation-row-{id}")))
            .debug_selector(|| format!("automation-row-{id}"))
            .w_full()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(10.0))
            .py(px(9.0))
            .rounded(px(8.0))
            .cursor_pointer()
            .text_size(px(13.0))
            .when(menu_open, |row| row.bg(p::hover()))
            .hover(|style| style.bg(p::hover()))
            .on_click(
                cx.surface_listener(move |shell, event: &ClickEvent, window, cx| {
                    // A held request has no session yet: its row asks for the
                    // decision instead.
                    if held {
                        shell.automations.row_menu = Some((id, event.position()));
                        cx.notify();
                    } else {
                        shell.open_automation_row(id, window, cx)
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.surface_listener(move |shell, event: &MouseDownEvent, _window, cx| {
                    shell.automations.row_menu = Some((id, event.position));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(div().w(px(18.0)).flex_none().child(leading))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .min_w_0()
                            .ellipsize()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(if state == AutomationRowState::Paused {
                                p::muted()
                            } else {
                                p::text()
                            })
                            .child(automation.name.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .ellipsize()
                            .text_size(px(12.0))
                            .text_color(p::muted())
                            .child(subtitle),
                    ),
            )
            .child(
                div()
                    .w(px(112.0))
                    .flex_none()
                    .min_w_0()
                    .ellipsize()
                    .text_size(px(12.5))
                    .text_color(if dim { p::muted() } else { p::icon_fg() })
                    .child(automation_next_label(automation, settings, now, &context)),
            )
            .child(
                div()
                    .w(px(178.0))
                    .flex_none()
                    .min_w_0()
                    .text_size(px(12.5))
                    .text_color(p::quiet_text())
                    .child(result),
            )
            .into_any_element()
    }

    /// A row opens the session it runs in, else (before its first run) its
    /// editor.
    fn open_automation_row(
        &mut self,
        id: AutomationId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(automation) = self.automations.store.automation(id).cloned() else {
            return;
        };
        let session = automation_session_id(&automation).and_then(|session| {
            self.sessions
                .read(cx)
                .backend_task(session)
                .map(|task| (task.id, task.title.clone()))
        });
        match session {
            Some((task, title)) => self.open_session(task, title, cx),
            None => self.open_automation_edit(id, window, cx),
        }
    }

    /// A row's action menu, at the pointer. Mounted at the window root.
    pub(in crate::shell) fn automation_row_menu(
        &self,
        id: AutomationId,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(automation) = self.automations.store.automation(id) else {
            return div().into_any_element();
        };
        let completed = automation.completed;
        let enabled = automation.enabled;
        let held = self.pending_automation_access(id).is_some();
        let webhook = self.automations.store.settings(id).is_some_and(|settings| {
            matches!(
                TriggerKind::of(&settings.trigger),
                Some(TriggerKind::Webhook | TriggerKind::Plugin)
            )
        });
        let viewport = window.viewport_size();
        let placement = place_pointer_overlay(
            f32::from(viewport.width),
            f32::from(viewport.height),
            f32::from(position.x),
            f32::from(position.y),
            ROW_MENU_WIDTH,
            ROW_MENU_HEIGHT
                + if held { ROW_MENU_ACCESS_HEIGHT } else { 0.0 }
                + if webhook { ROW_MENU_ITEM_HEIGHT } else { 0.0 },
        );
        let locale = self.locale();
        let mut menu = div()
            .id("automation-row-menu")
            .occlude()
            .absolute()
            .left(px(placement.x))
            .top(px(placement.y))
            .w(px(ROW_MENU_WIDTH))
            .p(px(4.0))
            .flex()
            .flex_col()
            .rounded(px(12.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .shadow_sm()
            .on_mouse_down_out(cx.surface_listener(|shell, _event, _window, cx| {
                shell.automations.row_menu = None;
                cx.notify();
            }));
        if held {
            menu = menu
                .child(automation_menu_item(
                    "automation-menu-access-approve",
                    "circle-check",
                    localized(locale, "承認して実行", "Approve and run"),
                    true,
                    false,
                    cx.surface_listener(move |shell, _event, _window, cx| {
                        shell.automations.row_menu = None;
                        shell.decide_automation_access(id, true, cx);
                    }),
                ))
                .child(automation_menu_item(
                    "automation-menu-access-decline",
                    "circle-x",
                    localized(locale, "却下", "Decline"),
                    true,
                    false,
                    cx.surface_listener(move |shell, _event, _window, cx| {
                        shell.automations.row_menu = None;
                        shell.decide_automation_access(id, false, cx);
                    }),
                ))
                .child(
                    div()
                        .mx(px(4.0))
                        .my(px(4.0))
                        .h(px(1.0))
                        .bg(p::card_border()),
                );
        }
        menu = menu.child(automation_menu_item(
            "automation-menu-run",
            "play",
            self.text(T::AutomationRunNow),
            !completed,
            false,
            cx.surface_listener(move |shell, _event, _window, cx| {
                shell.automations.row_menu = None;
                shell.run_automation_now(id, cx);
            }),
        ));
        if !completed {
            menu = menu.child(automation_menu_item(
                "automation-menu-pause",
                if enabled { "pause" } else { "play" },
                self.text(if enabled {
                    T::AutomationPause
                } else {
                    T::AutomationResume
                }),
                true,
                false,
                cx.surface_listener(move |shell, _event, _window, cx| {
                    shell.automations.row_menu = None;
                    shell.set_automation_enabled(id, !enabled, cx);
                }),
            ));
        }
        menu = menu.child(automation_menu_item(
            "automation-menu-edit",
            "pencil",
            self.text(T::AutomationEdit),
            true,
            false,
            cx.surface_listener(move |shell, _event, window, cx| {
                shell.automations.row_menu = None;
                shell.open_automation_edit(id, window, cx);
            }),
        ));
        if webhook {
            menu = menu.child(automation_menu_item(
                "automation-menu-copy-webhook-path",
                "copy",
                localized(locale, "Webhook パスをコピー", "Copy webhook path"),
                true,
                false,
                cx.surface_listener(move |shell, _event, _window, cx| {
                    shell.automations.row_menu = None;
                    shell.copy_automation_webhook_path(id, cx);
                }),
            ));
        }
        menu.child(
            div()
                .mx(px(4.0))
                .my(px(4.0))
                .h(px(1.0))
                .bg(p::card_border()),
        )
        .child(automation_menu_item(
            "automation-menu-delete",
            "trash-2",
            self.text(T::AutomationDelete),
            true,
            true,
            cx.surface_listener(move |shell, _event, _window, cx| {
                shell.automations.row_menu = None;
                shell.automations.deleting = shell.automations.store.automation(id).cloned();
                cx.notify();
            }),
        ))
        .popup_motion(if placement.x < f32::from(position.x) {
            PopupSide::Left
        } else {
            PopupSide::Right
        })
        .into_any_element()
    }

    /// The path a sender delivers the webhook to, on the clipboard.
    pub(in crate::shell) fn copy_automation_webhook_path(
        &mut self,
        id: AutomationId,
        cx: &mut Context<Self>,
    ) {
        let plugin = self
            .automations
            .store
            .settings(id)
            .is_some_and(|s| s.trigger.as_plugin().is_some());
        let path = if plugin {
            crate::automations::intake::plugin_webhook_path(Some(id))
        } else {
            webhook_path(Some(id))
        };
        cx.write_to_clipboard(ClipboardItem::new_string(path));
        let copied = localized(
            self.locale(),
            "Webhook パスをコピーしました",
            "Copied the webhook path",
        );
        self.show_toast(copied.into(), false, cx);
        cx.notify();
    }

    /// Confirms deleting an automation. Its sessions are kept.
    pub(in crate::shell) fn automation_delete_confirmation(
        &self,
        automation: Automation,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = self.text_with(T::AutomationDeleteTitle, &[("name", &automation.name)]);
        self.blocking_confirmation_dialog(
            "automation-delete-backdrop",
            "automation-delete",
            448.0,
            title,
            self.text(T::AutomationDeleteBody),
            None,
            "automation-delete-cancel",
            "automation-delete-confirm",
            self.text(T::AutomationDelete),
            cx.surface_listener(|shell, _event, _window, cx| {
                shell.activate_blocking_confirmation(cx)
            }),
            cx,
        )
    }
}

/// The colour of a last result's dot.
pub(in crate::shell) fn outcome_dot(tone: OutcomeTone) -> Rgba {
    match tone {
        OutcomeTone::Reported | OutcomeTone::Running => p::blue(),
        OutcomeTone::Quiet => p::muted(),
        OutcomeTone::Failed | OutcomeTone::Attention => p::failed_marker(),
    }
}

pub(in crate::shell) fn automation_menu_item(
    id: &'static str,
    icon_name: &'static str,
    label: &'static str,
    enabled: bool,
    danger: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let color = if danger {
        p::error_text()
    } else {
        p::icon_fg()
    };
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(8.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .text_size(px(12.0))
        .text_color(color)
        .child(icon(icon_name, 14.0, color))
        .child(label)
        .when(!enabled, |item| item.opacity(0.4))
        .when(enabled, |item| {
            item.cursor_pointer()
                .hover(|style| {
                    style.bg(p::hover()).text_color(if danger {
                        p::error_text()
                    } else {
                        p::text()
                    })
                })
                .on_click(on_click)
        })
}

#[cfg(test)]
mod tests {
    use backend_protocol::{AutomationId, AutomationList};

    use super::*;
    use crate::automations::list::tests::{automation, id};

    #[gpui::test]
    fn thousands_of_automations_build_only_the_rows_in_view(cx: &mut gpui::TestAppContext) {
        const COUNT: u32 = 3_000;
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) =
            crate::shell::test_host::open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        crate::shell::test_host::open_fixture_project(&shell, cx);
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..10 {
                let tick = Duration::from_millis(50);
                clock.advance(tick);
                cx.executor().advance_clock(tick);
                cx.run_until_parked();
            }
        };
        let automations = (1..=COUNT)
            .map(|n| {
                let mut automation = automation();
                automation.id = id(n);
                automation.name = format!("automation {n:05}");
                automation
            })
            .collect();
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell
                    .automations
                    .store
                    .apply(crate::automations::store::configured(AutomationList {
                        automations,
                        quiet_session_ids: Vec::new(),
                        session_runs: Vec::new(),
                    }));
                shell.open_automations(cx);
            })
        });
        settle(cx);

        let built = |cx: &mut gpui::VisualTestContext| {
            (1..=COUNT)
                .filter(|n| {
                    let selector: &'static str = Box::leak(
                        format!("automation-row-{}", id::<AutomationId>(*n)).into_boxed_str(),
                    );
                    cx.debug_bounds(selector).is_some()
                })
                .collect::<Vec<_>>()
        };
        let visible = built(cx);
        let viewport = cx.update(|window, _| f32::from(window.viewport_size().height));
        assert_eq!(visible.first(), Some(&1), "the list starts at the top");
        assert!(
            (visible.len() as f32) < viewport / 30.0,
            "a screenful of {COUNT} rows is built, built {}",
            visible.len()
        );

        // The last row is reachable by scrolling, and a refresh with the same
        // automations keeps the derived rows.
        let entries = cx.update(|_, cx| {
            let shell = shell.read(cx);
            let tab = shell.automations.tab_list.borrow();
            let tab = tab.as_ref().expect("the tab is shown");
            tab.state.scroll_to_end();
            tab.entries.clone()
        });
        cx.update(|window, _| window.refresh());
        settle(cx);
        assert_eq!(built(cx).last(), Some(&COUNT));
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let same = shell.automations.store.automations().to_vec();
                shell
                    .automations
                    .store
                    .apply(crate::automations::store::configured(AutomationList {
                        automations: same,
                        quiet_session_ids: Vec::new(),
                        session_runs: Vec::new(),
                    }));
                cx.notify();
            })
        });
        settle(cx);
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            let tab = shell.automations.tab_list.borrow();
            assert!(Rc::ptr_eq(&tab.as_ref().unwrap().entries, &entries));
        });
    }

    /// A sender's request held for approval reads as such on its row, and
    /// its menu leads with the two decisions.
    #[gpui::test]
    fn a_held_request_offers_approve_and_decline(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) =
            crate::shell::test_host::open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        crate::shell::test_host::open_fixture_project(&shell, cx);
        let mut list = crate::automations::store::configured(AutomationList {
            automations: vec![automation()],
            quiet_session_ids: Vec::new(),
            session_runs: Vec::new(),
        });
        let view = &mut list.automations[0];
        view.settings.trigger = backend_protocol::AutomationTrigger::SlackMention {
            workspace: "T1".into(),
            channel: "eng-requests".into(),
            mention: Some("@chro".into()),
            continue_thread: true,
        };
        view.automation.last_run.as_mut().unwrap().external =
            Some(backend_protocol::AutomationOrigin {
                trigger: view.settings.trigger.clone(),
                author: "U1".into(),
                channel: "eng-requests".into(),
                thread_url: String::new(),
                max_minutes: 30,
                max_turns: 40,
                require_approval_for_external_writes: true,
                status: backend_protocol::IntakeStatus::AccessPending,
            });
        let held = view.automation.last_run.as_ref().unwrap().run.id;
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.automations.store.apply(list);
                shell.open_automations(cx);
                assert_eq!(shell.pending_automation_access(id(1)), Some(held));
                shell.automations.row_menu = Some((id(1), gpui::point(px(200.0), px(200.0))));
                cx.notify();
            })
        });
        cx.run_until_parked();
        let row: &'static str =
            Box::leak(format!("automation-row-{}", id::<AutomationId>(1)).into_boxed_str());
        assert!(cx.debug_bounds(row).is_some(), "the held row is drawn");
        for item in [
            "automation-menu-access-approve",
            "automation-menu-access-decline",
            "automation-menu-run",
        ] {
            assert!(cx.debug_bounds(item).is_some(), "{item} is in the menu");
        }
        let approve = cx.debug_bounds("automation-menu-access-approve").unwrap();
        let run = cx.debug_bounds("automation-menu-run").unwrap();
        assert!(approve.origin.y < run.origin.y, "the decisions lead");
    }

    /// A webhook's menu copies the path its sender delivers to; another
    /// trigger's menu has no such item.
    #[gpui::test]
    fn a_webhook_rows_menu_copies_its_path(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) =
            crate::shell::test_host::open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        crate::shell::test_host::open_fixture_project(&shell, cx);
        let mut list = crate::automations::store::configured(AutomationList {
            automations: vec![automation()],
            quiet_session_ids: Vec::new(),
            session_runs: Vec::new(),
        });
        list.automations[0].settings.trigger = backend_protocol::AutomationTrigger::Webhook {
            key_id: "hook-0123".into(),
            payload_pointer: String::new(),
        };
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.automations.store.apply(list);
                shell.open_automations(cx);
                shell.automations.row_menu = Some((id(1), gpui::point(px(200.0), px(200.0))));
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(cx
            .debug_bounds("automation-menu-copy-webhook-path")
            .is_some());
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.copy_automation_webhook_path(id(1), cx)
            })
        });
        let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(
            copied,
            Some(format!(
                "/rpc/automations/{}/webhook",
                id::<AutomationId>(1)
            ))
        );
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let schedule = crate::automations::store::configured(AutomationList {
                    automations: vec![automation()],
                    quiet_session_ids: Vec::new(),
                    session_runs: Vec::new(),
                });
                shell.automations.store.apply(schedule);
                shell.automations.row_menu = Some((id(1), gpui::point(px(200.0), px(200.0))));
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(cx
            .debug_bounds("automation-menu-copy-webhook-path")
            .is_none());
    }
}
