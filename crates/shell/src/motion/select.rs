use std::rc::Rc;

use gpui::prelude::*;
use gpui::{deferred, div, px, App, RenderOnce, SharedString, Window};

use fluid_ui::{surface::StyledSurface as _, Theme};

use super::{surface_interactive, PopupSide, SurfaceMotionExt as _, SurfaceStore, POPUP_DURATION};

type ToggleHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type SelectHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;
type ItemControl = Rc<dyn Fn(usize) -> String>;

/// Where the field and its options record their laid-out bounds for the
/// accessibility tree: the field under `trigger`, option `i` under
/// `item(i)`.
struct SelectLayout {
    nodes: crate::shell::PaintedNodes,
    trigger: String,
    item: ItemControl,
}

/// A field and its retained option menu share the same lifecycle as popovers.
#[derive(IntoElement)]
pub struct Select {
    surfaces: SurfaceStore,
    id: SharedString,
    options: Vec<SharedString>,
    groups: std::collections::BTreeMap<usize, SharedString>,
    selected: Option<usize>,
    placeholder: SharedString,
    open: bool,
    on_toggle: Option<ToggleHandler>,
    on_select: Option<SelectHandler>,
    layout: Option<SelectLayout>,
}

impl Select {
    pub fn new(
        surfaces: &SurfaceStore,
        id: impl Into<SharedString>,
        options: impl IntoIterator<Item = impl Into<SharedString>>,
        selected: Option<usize>,
    ) -> Self {
        Self {
            surfaces: surfaces.clone(),
            id: id.into(),
            options: options.into_iter().map(Into::into).collect(),
            selected,
            groups: Default::default(),
            placeholder: "Select…".into(),
            open: false,
            on_toggle: None,
            on_select: None,
            layout: None,
        }
    }

    pub fn groups(mut self, groups: impl IntoIterator<Item = (usize, SharedString)>) -> Self {
        self.groups = groups.into_iter().collect();
        self
    }

    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }
    pub fn on_toggle(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
    pub fn on_select(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }

    /// Records the field's laid-out bounds under the accessibility control
    /// `trigger`, and option `i`'s under `item(i)`.
    pub(crate) fn laid_out(
        mut self,
        nodes: &crate::shell::PaintedNodes,
        trigger: impl Into<String>,
        item: impl Fn(usize) -> String + 'static,
    ) -> Self {
        self.layout = Some(SelectLayout {
            nodes: nodes.clone(),
            trigger: trigger.into(),
            item: Rc::new(item),
        });
        self
    }
}

impl RenderOnce for Select {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let open = self.open;
        let selected = self.selected;
        let value = selected.and_then(|index| self.options.get(index).cloned());
        let layout = self.layout.map(Rc::new);
        let item_layout = layout.clone();
        let trigger = div()
            .id(SharedString::from(format!("{}-trigger", self.id)))
            .focusable()
            .tab_stop(true)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .h(px(32.0))
            .px(px(10.0))
            .rounded(theme.radius_md)
            .cursor_pointer()
            .text_size(px(12.0))
            .text_color(if value.is_some() {
                theme.foreground
            } else {
                theme.muted_foreground
            })
            .hover(|style| style.bg(theme.hover))
            .when(open, |trigger| trigger.bg(theme.active))
            .bg(theme.surface_bg(3))
            .border_1()
            .border_color(theme.border)
            .when_some(self.on_toggle.clone(), |trigger, handler| {
                trigger.on_click(move |_, window, cx| handler(!open, window, cx))
            })
            .child(value.unwrap_or(self.placeholder))
            .child(
                div()
                    .text_size(px(9.0))
                    .text_color(theme.muted_foreground)
                    .child(if open { "▲" } else { "▼" }),
            );
        let menu = self.surfaces.render(
            format!("select-{}", self.id),
            open.then_some((self.options, selected)),
            POPUP_DURATION,
            |(options, selected)| {
                let interactive = surface_interactive();
                div()
                    .id(SharedString::from(format!("{}-menu", self.id)))
                    .absolute()
                    .top(px(36.0))
                    .left_0()
                    .min_w(px(200.0))
                    .max_h(px(320.0))
                    .overflow_y_scroll()
                    .occlude()
                    .flex()
                    .flex_col()
                    .p(px(4.0))
                    .rounded(theme.radius_lg)
                    .surface(4, cx)
                    .when_some(self.on_toggle, |menu, handler| {
                        menu.on_mouse_down_out(move |_, window, cx| {
                            if interactive {
                                handler(false, window, cx);
                            }
                        })
                    })
                    .children(options.into_iter().enumerate().map(|(index, option)| {
                        let handler = self.on_select.clone();
                        let item_layout = item_layout.clone();
                        div()
                            .flex()
                            .flex_col()
                            .when_some(self.groups.get(&index).cloned(), |row, heading| {
                                row.child(
                                    div()
                                        .px(px(10.0))
                                        .py(px(6.0))
                                        .text_size(px(11.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.muted_foreground)
                                        .child(heading),
                                )
                            })
                            .child(laid_out_option(
                                item_layout.as_deref(),
                                index,
                                div()
                                    .id(index)
                                    .focusable()
                                    .tab_stop(true)
                                    .flex()
                                    .items_center()
                                    .gap(px(16.0))
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .rounded(px(6.0))
                                    .text_size(px(12.0))
                                    .text_color(theme.foreground)
                                    .cursor_pointer()
                                    .hover(|style| style.bg(theme.hover))
                                    .on_click(move |_, window, cx| {
                                        if interactive {
                                            if let Some(handler) = handler.as_ref() {
                                                handler(index, window, cx);
                                            }
                                        }
                                    })
                                    .child(format!(
                                        "{} {}",
                                        if selected == Some(index) {
                                            "✓"
                                        } else {
                                            "\u{2007}"
                                        },
                                        option
                                    )),
                            ))
                    }))
                    .popup_motion(PopupSide::Bottom)
            },
        );
        let trigger = match layout.as_deref() {
            Some(layout) => layout.nodes.laid_out(vec![layout.trigger.clone()], trigger),
            None => trigger.into_any_element(),
        };
        div()
            .relative()
            .w_full()
            .child(trigger)
            .children(menu.map(|menu| deferred(menu).with_priority(50)))
    }
}

/// Option `index`'s row, recording its bounds when the select has a layout.
fn laid_out_option(
    layout: Option<&SelectLayout>,
    index: usize,
    row: impl IntoElement,
) -> gpui::AnyElement {
    match layout {
        Some(layout) => layout.nodes.laid_out(vec![(layout.item)(index)], row),
        None => row.into_any_element(),
    }
}
