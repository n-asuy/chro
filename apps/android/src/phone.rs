//! The app's one view: the store, where the user is, and the device services
//! it asks for (the keyboard and the system notifications).
use crate::fixture;
use crate::m3::{self, SchemeExt, FAMILY};
use crate::navigation::{Field, Navigation, Sheet, Tab};
use crate::notices::{notices, Notices};
use crate::store::Store;
use chrono::{DateTime, Utc};
use gpui::{
    div, prelude::*, px, AnyElement, App, Context, IntoElement, ScrollHandle, Task, Window,
};
use ios::screens::session::question_flow::QuestionFlow;
use ios::services::conversation::ApprovalResponse;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

/// What the app asks of Android.
pub trait Device {
    /// Focuses the text field with `text` in it and shows the keyboard.
    fn edit(&self, text: &str);
    fn dismiss_keyboard(&self);
    /// Replaces the posted notifications with these.
    fn publish(&self, notices: &Notices);
}

/// The system bars and the keyboard, in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
    pub top: f32,
    pub bottom: f32,
    pub keyboard: f32,
}

impl Insets {
    /// What the bottom edge of the content clears.
    pub fn floor(&self) -> f32 {
        self.bottom.max(self.keyboard)
    }
}

/// What outlives a lost surface: the workspace and where the user is.
#[derive(Clone)]
pub struct Saved {
    pub store: Store,
    pub nav: Navigation,
}

impl Saved {
    /// The synthetic workspace, opened on the first destination.
    pub fn fresh(now: DateTime<Utc>) -> Self {
        Self {
            store: fixture::store(now),
            nav: Navigation::default(),
        }
    }
}

pub struct Phone {
    pub(crate) store: Store,
    pub(crate) nav: Navigation,
    pub(crate) insets: Insets,
    device: Rc<dyn Device>,
    published: Option<Notices>,
    pub(crate) lists: HashMap<&'static str, ScrollHandle>,
    pub(crate) conversation_scroll: ScrollHandle,
    _ticker: Task<()>,
}

impl Phone {
    pub fn new(device: Rc<dyn Device>, saved: Saved, cx: &mut Context<Self>) -> Self {
        // Countdowns and relative times move on with the clock.
        let ticker = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_secs(20))
                .await;
            if this.update(cx, |this, cx| this.changed(cx)).is_err() {
                return;
            }
        });
        let mut phone = Self {
            store: saved.store,
            nav: saved.nav,
            insets: Insets::default(),
            device,
            published: None,
            lists: HashMap::new(),
            conversation_scroll: ScrollHandle::new(),
            _ticker: ticker,
        };
        phone.publish();
        phone
    }

    pub fn save(&self) -> Saved {
        Saved {
            store: self.store.clone(),
            nav: self.nav.clone(),
        }
    }

    pub(crate) fn now() -> DateTime<Utc> {
        Utc::now()
    }

    /// Re-renders and brings the notifications up to date.
    pub(crate) fn changed(&mut self, cx: &mut Context<Self>) {
        self.publish();
        cx.notify();
    }

    fn publish(&mut self) {
        let next = notices(&self.store, Self::now());
        if self.published.as_ref() != Some(&next) {
            self.device.publish(&next);
            self.published = Some(next);
        }
    }

    pub(crate) fn list_scroll(&mut self, key: &'static str) -> ScrollHandle {
        self.lists.entry(key).or_default().clone()
    }

    pub fn set_insets(&mut self, insets: Insets, cx: &mut Context<Self>) {
        if self.insets != insets {
            self.insets = insets;
            cx.notify();
        }
    }

    /// The text field changed: the composer or a free answer takes it.
    pub fn typed(&mut self, text: String, composing: bool, cx: &mut Context<Self>) {
        self.nav.composing = composing;
        match self.nav.field.clone() {
            Some(Field::Composer(id)) => {
                self.nav.drafts.insert(id, text);
            }
            Some(Field::Other(id)) => {
                if let Some(waiting) = self.store.waiting.get_mut(&id) {
                    waiting.flow.set_other_text(text);
                }
            }
            None => return,
        }
        cx.notify();
    }

    /// The system Back; false lets Android leave the app.
    pub fn back(&mut self, cx: &mut Context<Self>) -> bool {
        let had_field = self.nav.field.is_some();
        let handled = self.nav.back();
        if had_field && self.nav.field.is_none() {
            self.device.dismiss_keyboard();
        }
        cx.notify();
        handled
    }

    pub fn select(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.leave_field();
        self.nav.select(tab);
        cx.notify();
    }

    /// Opens a conversation: it reads as viewed, and its question shows.
    pub fn open(&mut self, id: &str, cx: &mut Context<Self>) {
        self.leave_field();
        let waiting = self.store.waiting.contains_key(id);
        self.store.mark_viewed(id, Self::now());
        self.nav.open(id, waiting);
        self.conversation_scroll = ScrollHandle::new();
        self.conversation_scroll.scroll_to_bottom();
        self.changed(cx);
    }

    pub fn present(&mut self, sheet: Sheet, cx: &mut Context<Self>) {
        self.leave_field();
        self.nav.present(sheet);
        cx.notify();
    }

    pub(crate) fn dismiss_sheet(&mut self, cx: &mut Context<Self>) {
        self.leave_field();
        self.nav.sheet = None;
        cx.notify();
    }

    fn leave_field(&mut self) {
        if self.nav.field.take().is_some() {
            self.device.dismiss_keyboard();
        }
    }

    /// Starts typing into `field`, the keyboard holding what it already has.
    pub(crate) fn focus(&mut self, field: Field, cx: &mut Context<Self>) {
        let text = match &field {
            Field::Composer(id) => self.nav.draft(id).to_owned(),
            Field::Other(id) => self
                .store
                .waiting
                .get(id)
                .map(|w| w.flow.other_text().to_owned())
                .unwrap_or_default(),
        };
        self.device.edit(&text);
        self.nav.field = Some(field);
        cx.notify();
    }

    /// Moves a session's question on; a settled answer closes its sheet.
    pub(crate) fn step(
        &mut self,
        id: &str,
        step: impl FnOnce(&mut QuestionFlow) -> Option<ApprovalResponse>,
        cx: &mut Context<Self>,
    ) {
        if self.store.step(id, step).is_some() {
            if self.nav.sheet == Some(Sheet::Questions(id.to_owned())) {
                self.nav.sheet = None;
            }
            self.leave_field();
        }
        self.changed(cx);
    }

    /// A reply sent from the question's notification.
    pub fn answer(&mut self, id: &str, reply: &str, cx: &mut Context<Self>) {
        if self.store.answer(id, reply).is_some()
            && self.nav.sheet == Some(Sheet::Questions(id.to_owned()))
        {
            self.nav.sheet = None;
        }
        self.changed(cx);
    }

    pub(crate) fn stop(&mut self, id: &str, cx: &mut Context<Self>) {
        self.store.stop(id);
        self.changed(cx);
    }

    pub(crate) fn send(&mut self, id: &str, cx: &mut Context<Self>) {
        let draft = self.nav.draft(id).to_owned();
        if self.store.send(id, &draft) {
            self.nav.drafts.remove(id);
            if self.nav.field.is_some() {
                self.device.edit("");
            }
            self.conversation_scroll.scroll_to_bottom();
        }
        self.changed(cx);
    }
}

impl Render for Phone {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = cx.scheme().clone();
        let screen: AnyElement = match self.nav.current().map(str::to_owned) {
            Some(id) => self.conversation(&id, window, cx),
            None => self.destination(cx),
        };
        let sheet = self.nav.sheet.clone().map(|sheet| match sheet {
            Sheet::Questions(id) => self.question_sheet(&id, cx),
            Sheet::References(id) => self.references_sheet(&id, cx),
        });
        let menu = self.nav.menu.then(|| self.overflow_menu(cx));
        div()
            .size_full()
            .relative()
            .bg(s.surface)
            .text_color(s.on_surface)
            .font_family(FAMILY)
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .pt(px(self.insets.top))
                    .child(screen),
            )
            .children(sheet)
            .children(menu)
    }
}

impl Phone {
    /// One of the four destinations, with the navigation bar.
    fn destination(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = cx.scheme().clone();
        let body = match self.nav.tab {
            Tab::Sessions => self.sessions_screen(cx),
            Tab::Inbox => self.inbox_screen(cx),
            tab => m3::AppBar {
                navigation: None,
                title: tab.label().into(),
                subtitle: None,
                actions: Vec::new(),
            }
            .render(&s),
        };
        let tab = self.nav.tab;
        let badge = self.store.waiting_count();
        let glyph = |t: Tab| -> AnyElement {
            let color = if t == tab {
                s.on_secondary_container
            } else {
                s.on_surface_variant
            };
            match t {
                Tab::Sessions => m3::icon("message-square", 22., color),
                Tab::Inbox => {
                    ios::ui::glyphs::glyph("brand/inbox-tray.svg", 22., color).into_any_element()
                }
                Tab::Automations => m3::icon("calendar-check", 22., color),
                Tab::Search => m3::icon("search", 22., color),
            }
        };
        let phone = cx.entity().downgrade();
        let bar = m3::navigation_bar(
            Tab::ALL
                .into_iter()
                .map(|t| m3::Destination {
                    id: t.label(),
                    label: t.label(),
                    glyph: glyph(t),
                    selected: t == tab,
                    badge: if t == Tab::Inbox { badge } else { 0 },
                })
                .collect(),
            self.insets.bottom,
            move |label, _, cx| {
                let Some(t) = Tab::ALL.into_iter().find(|t| t.label() == label) else {
                    return;
                };
                phone.update(cx, |this, cx| this.select(t, cx)).ok();
            },
            &s,
        );
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().flex().flex_col().child(body))
            .child(bar)
            .when(tab == Tab::Sessions, |d| {
                d.child(
                    div()
                        .absolute()
                        .right(px(16.))
                        .bottom(px(64. + self.insets.bottom + 16.))
                        .child(m3::extended_fab("new-chat", "square-pen", "New chat", &s)),
                )
            })
            .into_any_element()
    }

    /// The app bar's overflow menu: what the open screen offers.
    fn overflow_menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = cx.scheme().clone();
        let current = self.nav.current().map(str::to_owned);
        let item = current.map(|id| {
            m3::text(div(), 16., 400.)
                .id("menu-references")
                .h(px(48.))
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(12.))
                .active(|i| i.bg(gpui::hsla(0., 0., 0., 0.08)))
                .child(m3::icon("link", 22., s.on_surface_variant))
                .child("References")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.present(Sheet::References(id.clone()), cx)
                }))
        });
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("menu-scrim")
                    .absolute()
                    .inset_0()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.nav.menu = false;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("menu")
                    .occlude()
                    .absolute()
                    .top(px(self.insets.top + 8.))
                    .right(px(8.))
                    .min_w(px(196.))
                    .py(px(8.))
                    .rounded(px(4.))
                    .bg(s.surface_container)
                    .shadow(m3::elevation(1))
                    .children(item),
            )
            .into_any_element()
    }

    pub(crate) fn open_menu(&mut self, cx: &mut Context<Self>) {
        self.leave_field();
        self.nav.menu = true;
        cx.notify();
    }
}

/// Installs the theme the screens read: the iPhone app's palette and fonts
/// (shared glyph colours, Markdown) and the Material scheme.
pub fn install_theme(cx: &mut App) {
    ios::theme::Theme::install(ios::theme::Appearance::Light, cx);
    cx.set_global(m3::Scheme::light());
}
