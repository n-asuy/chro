//! The request's text and attachments have independent folding boundaries.

use super::*;

#[derive(Clone, Copy)]
pub(super) enum RequestMeasure {
    TextHeight,
    ChipsWidth,
    ChipsRoom,
}

impl RequestMeasure {
    fn key(self, message_key: &str) -> String {
        let suffix = match self {
            Self::TextHeight => "text-height",
            Self::ChipsWidth => "chips-width",
            Self::ChipsRoom => "chips-room",
        };
        format!("request-{suffix}-{message_key}")
    }
}

/// Where a request bubble is drawn. The transcript row owns the request's fold
/// state and measurements; the other surfaces only show it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum RequestSurface {
    /// The request's own row in the conversation.
    Transcript,
    /// The copy pinned above the transcript while its turn scrolls by. It is a
    /// landmark, so it stays two lines tall whatever the row's fold state; the
    /// toggle lives on the row, where it can never be pushed off screen.
    PinnedHeader,
    /// The request shown in the sidebar's session preview.
    SidebarPreview,
}

impl RequestSurface {
    pub fn shows_expanded(self, row_expanded: bool) -> bool {
        row_expanded && self != Self::PinnedHeader
    }

    pub fn has_fold_toggle(self) -> bool {
        self != Self::PinnedHeader
    }

    /// The pinned copy may be laid out at a different width than its row, so
    /// letting it write the row's measurements would make the two fight.
    pub fn measures(self) -> bool {
        self != Self::PinnedHeader
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct RequestMeasurements {
    pub text_height: Option<f32>,
    pub chips_width: Option<f32>,
    pub chips_room: Option<f32>,
}

impl RequestMeasurements {
    pub fn foldable(self, two_lines_height: f32, has_notes: bool) -> bool {
        self.text_height
            .is_some_and(|height| height > two_lines_height + 1.0)
            || self
                .chips_width
                .zip(self.chips_room)
                .is_some_and(|(width, room)| width > room + 1.0)
            || has_notes
    }
}

impl ChroShell {
    pub(super) fn request_measurements(&self, message_key: &str) -> RequestMeasurements {
        let get = |metric: RequestMeasure| {
            self.conversation_views
                .measured_long_messages
                .get(&metric.key(message_key))
                .copied()
        };
        RequestMeasurements {
            text_height: get(RequestMeasure::TextHeight),
            chips_width: get(RequestMeasure::ChipsWidth),
            chips_room: get(RequestMeasure::ChipsRoom),
        }
    }

    /// Attached to the unclipped child for natural size, or to its viewport for
    /// available width. Measurements stay fixed while the request is unfolded.
    pub(super) fn request_measurement(
        &self,
        message_key: &str,
        metric: RequestMeasure,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = metric.key(message_key);
        let shell = cx.weak_entity();
        canvas(
            move |bounds, _window, cx| {
                let measurement = f32::from(match metric {
                    RequestMeasure::TextHeight => bounds.size.height,
                    RequestMeasure::ChipsWidth | RequestMeasure::ChipsRoom => bounds.size.width,
                });
                let key = key.clone();
                let shell = shell.clone();
                cx.defer(move |cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        let measurements = &mut shell.conversation_views.measured_long_messages;
                        if measurements
                            .get(&key)
                            .is_none_or(|old| (old - measurement).abs() > 0.5)
                        {
                            measurements.insert(key, measurement);
                            shell.notify_transcript_presentation(cx);
                        }
                    });
                });
            },
            |_bounds, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    pub(super) fn request_fold_toggle(
        &self,
        tab_id: TabId,
        message_key: &str,
        expanded: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = message_key.to_owned();
        let shell = cx.weak_entity();
        div()
            .id(SharedString::from(format!("request-fold-{message_key}")))
            .track_focus(&self.transcript_control_focus(&format!("request-fold-{message_key}"), cx))
            .size(px(20.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(|style| style.bg(p::hover()))
            .on_click(move |event: &ClickEvent, _, cx| {
                if !transcript_control_click(event) {
                    return;
                }
                cx.stop_propagation();
                let _ = shell.update(cx, |shell, cx| {
                    shell.set_long_message_expanded(tab_id, key.clone(), !expanded, cx);
                });
            })
            .child(icon(
                if expanded {
                    "chevron-up"
                } else {
                    "chevron-down"
                },
                14.0,
                p::muted(),
            ))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pinned_header_stays_folded_even_when_its_row_is_expanded() {
        assert!(!RequestSurface::PinnedHeader.shows_expanded(true));
        assert!(!RequestSurface::PinnedHeader.shows_expanded(false));
        assert!(RequestSurface::Transcript.shows_expanded(true));
        assert!(RequestSurface::SidebarPreview.shows_expanded(true));
        assert!(!RequestSurface::Transcript.shows_expanded(false));
    }

    #[test]
    fn only_the_pinned_header_lacks_a_toggle_and_measurements() {
        for surface in [RequestSurface::Transcript, RequestSurface::SidebarPreview] {
            assert!(surface.has_fold_toggle());
            assert!(surface.measures());
        }
        assert!(!RequestSurface::PinnedHeader.has_fold_toggle());
        assert!(!RequestSurface::PinnedHeader.measures());
    }

    #[test]
    fn two_lines_or_less_need_no_toggle() {
        let measurement = RequestMeasurements {
            text_height: Some(40.0),
            ..Default::default()
        };
        assert!(!measurement.foldable(40.0, false));
        assert!(measurement.foldable(39.0 - 1.0, false));
    }

    #[test]
    fn chips_have_their_own_line_outside_the_text_limit() {
        let measurement = RequestMeasurements {
            text_height: Some(40.0),
            chips_width: Some(100.0),
            chips_room: Some(300.0),
        };
        assert!(!measurement.foldable(40.0, false));
        assert!(RequestMeasurements {
            chips_width: Some(400.0),
            ..measurement
        }
        .foldable(40.0, false));
    }

    #[test]
    fn page_comments_need_a_toggle_even_without_text() {
        assert!(RequestMeasurements::default().foldable(40.0, true));
    }

    #[test]
    fn measurement_tolerates_subpixel_rounding() {
        let measurement = RequestMeasurements {
            text_height: Some(40.5),
            chips_width: Some(300.5),
            chips_room: Some(300.0),
        };
        assert!(!measurement.foldable(40.0, false));
    }
}
