//! The first of two layouts that fits (SwiftUI's `ViewThatFits(in: .horizontal)`):
//! the wide one while the row has room for it, otherwise the narrow one. The
//! element starts at the narrow width and grows to the wide one only from the
//! row's free space, ahead of spacers, so siblings keep their natural widths
//! (a label is not cut to "…") until even the narrow layout does not fit.
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Size, Style, Window,
};

/// How much ahead of a spacer (flex-grow 1) this element takes free space.
const GROWS_FIRST: f32 = 1_000_000.;

/// Free space a spacer kept from the wide layout's width is still room for it.
const TOLERANCE: f32 = 0.5;

pub fn first_that_fits(wide: impl IntoElement, narrow: impl IntoElement) -> FirstThatFits {
    FirstThatFits {
        wide: Some(wide.into_any_element()),
        narrow: Some(narrow.into_any_element()),
    }
}

pub struct FirstThatFits {
    wide: Option<AnyElement>,
    narrow: Option<AnyElement>,
}

/// The natural sizes of both layouts.
pub struct Measured {
    wide: Size<Pixels>,
    narrow: Size<Pixels>,
}

/// The layout drawn.
pub struct Chosen(Option<AnyElement>);

impl Element for FirstThatFits {
    type RequestLayoutState = Measured;
    type PrepaintState = Chosen;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Measured) {
        let natural = Size {
            width: AvailableSpace::MaxContent,
            height: AvailableSpace::MaxContent,
        };
        let mut measure = |element: &mut Option<AnyElement>| {
            element
                .as_mut()
                .map_or_else(Size::default, |e| e.layout_as_root(natural, window, cx))
        };
        let measured = Measured {
            wide: measure(&mut self.wide),
            narrow: measure(&mut self.narrow),
        };
        let mut style = Style {
            flex_grow: GROWS_FIRST,
            flex_shrink: 0.,
            flex_basis: measured.narrow.width.into(),
            ..Style::default()
        };
        style.max_size.width = measured.wide.width.max(measured.narrow.width).into();
        style.size.height = measured.wide.height.max(measured.narrow.height).into();
        (window.request_layout(style, None, cx), measured)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        measured: &mut Measured,
        window: &mut Window,
        cx: &mut App,
    ) -> Chosen {
        let (mut chosen, size) = if bounds.size.width >= measured.wide.width - gpui::px(TOLERANCE) {
            (self.wide.take(), measured.wide)
        } else {
            (self.narrow.take(), measured.narrow)
        };
        if let Some(element) = &mut chosen {
            let mut origin = bounds.origin;
            origin.y += (bounds.size.height - size.height) / 2.;
            element.prepaint_at(origin, window, cx);
        }
        Chosen(chosen)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Measured,
        chosen: &mut Chosen,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(element) = &mut chosen.0 {
            element.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{canvas, div, prelude::*, px, size, Context, TestAppContext};
    use std::cell::RefCell;
    use std::rc::Rc;

    /// A row: a label that may shrink to `label_min`, the two layouts (60
    /// and 20 wide), and a spacer (the composer's controls row).
    struct Row {
        label: Pixels,
        label_min: Pixels,
        drawn: Rc<RefCell<Vec<(&'static str, Pixels)>>>,
    }

    impl Render for Row {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let variant = |name: &'static str, width: f32| {
                let drawn = self.drawn.clone();
                div().w(px(width)).h(px(10.)).child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, _, _| drawn.borrow_mut().push((name, bounds.size.width)),
                    )
                    .size_full(),
                )
            };
            let label = self.drawn.clone();
            div()
                .flex()
                .flex_row()
                .w_full()
                .child(
                    div()
                        .flex_basis(self.label)
                        .min_w(self.label_min)
                        .h(px(10.))
                        .child(
                            canvas(
                                |_, _, _| {},
                                move |bounds, _, _, _| {
                                    label.borrow_mut().push(("label", bounds.size.width))
                                },
                            )
                            .size_full(),
                        ),
                )
                .child(first_that_fits(
                    variant("wide", 60.),
                    variant("narrow", 20.),
                ))
                .child(div().flex_1())
        }
    }

    fn draw(
        width: f32,
        label: f32,
        label_min: f32,
        cx: &mut TestAppContext,
    ) -> Vec<(&'static str, Pixels)> {
        let drawn = Rc::new(RefCell::new(Vec::new()));
        let shared = drawn.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Row {
            label: px(label),
            label_min: px(label_min),
            drawn: shared,
        });
        cx.simulate_resize(size(px(width), px(100.)));
        cx.run_until_parked();
        drawn.borrow_mut().clear();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let drawn = drawn.borrow().clone();
        drawn
    }

    #[gpui::test]
    fn the_wide_layout_is_drawn_while_it_fits(cx: &mut TestAppContext) {
        assert_eq!(
            draw(200., 100., 10., cx),
            [("label", px(100.)), ("wide", px(60.))]
        );
    }

    #[gpui::test]
    fn a_short_row_takes_the_narrow_layout_before_the_label_shrinks(cx: &mut TestAppContext) {
        // 150 = 100 + 50: ten short of the wide layout; the label keeps its width.
        assert_eq!(
            draw(150., 100., 10., cx),
            [("label", px(100.)), ("narrow", px(20.))]
        );
        // 110 = 100 + 10: the narrow layout's 20 do not fit either; the label gives up 10.
        assert_eq!(
            draw(110., 100., 10., cx),
            [("label", px(90.)), ("narrow", px(20.))]
        );
    }
}
