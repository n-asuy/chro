//! Static SVG diagrams and assistant-authored references to local artwork.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use pulldown_cmark::{Event, Parser, Tag, TagEnd, TextMergeStream};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum DiagramKind {
    Mermaid { dark: bool },
    Svg,
}

impl DiagramKind {
    pub(super) fn render(self, body: &str) -> Result<MermaidDiagram, String> {
        match self {
            Self::Mermaid { dark } => render_mermaid(body, dark),
            Self::Svg => diagram(body).ok_or_else(|| "Unsupported SVG".into()),
        }
    }
}

pub(super) fn closed_fence(source: &str) -> bool {
    let Some((first, rest)) = source.split_once('\n') else {
        return false;
    };
    let first = first.trim_start();
    let marker = if first.starts_with('~') { '~' } else { '`' };
    let count = first.len() - first.trim_start_matches(marker).len();
    let last = rest.lines().next_back().unwrap_or_default();
    count >= 3
        && last.len() - last.trim_start_matches(' ').len() <= 3
        && last.trim().len() >= count
        && last.trim().chars().all(|ch| ch == marker)
}

pub(super) fn complete(body: &str) -> bool {
    body.len() <= 256 * 1024 && body.contains("</svg>")
}

// Validate on the diagram worker before usvg can follow an image href.
// Bare <svg> tags are common in chat. Supply their missing XML namespace
// for the standalone decoder, leaving the original Raw source intact.
fn diagram(body: &str) -> Option<MermaidDiagram> {
    if !complete(body) {
        return None;
    }
    let doc = usvg::roxmltree::Document::parse(body).ok()?;
    let root = doc.root_element();
    if !root.has_tag_name("svg") {
        return None;
    }
    let mut artwork = false;
    for node in doc.descendants().filter(|n| n.is_element()) {
        artwork |= matches!(
            node.tag_name().name(),
            "path"
                | "circle"
                | "ellipse"
                | "line"
                | "polyline"
                | "polygon"
                | "rect"
                | "text"
                | "use"
        );
        if matches!(
            node.tag_name().name().to_ascii_lowercase().as_str(),
            "script"
                | "foreignobject"
                | "image"
                | "feimage"
                | "animate"
                | "animatemotion"
                | "animatetransform"
                | "set"
                | "iframe"
                | "audio"
                | "video"
        ) || node.attributes().any(|attr| {
            let name = attr.name().to_ascii_lowercase();
            name.starts_with("on") || (name == "href" && !attr.value().starts_with('#'))
        }) {
            return None;
        }
    }
    if !artwork {
        return None;
    }
    let mut svg = body.to_string();
    match root.tag_name().namespace() {
        Some("http://www.w3.org/2000/svg") => {}
        None if body[root.range()].starts_with("<svg") => {
            svg.insert_str(
                root.range().start + 4,
                r#" xmlns="http://www.w3.org/2000/svg""#,
            );
        }
        _ => return None,
    }
    let (width, height) = crate::user_images::dimensions(svg.as_bytes()).ok()?;
    let scale = (4096.0 / width as f32).min(1200.0 / height as f32).min(1.0);
    Some(MermaidDiagram {
        svg,
        width: width as f32 * scale,
        height: height as f32 * scale,
    })
}

fn data_url(diagram: &MermaidDiagram) -> String {
    format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(&diagram.svg)
    )
}

pub(super) fn image(diagram: &MermaidDiagram) -> crate::user_images::UserImage {
    crate::user_images::user_img(data_url(diagram))
}

fn local_svg(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("svg"))
        && !path.starts_with("//")
        && is_file_candidate(path)
        && attached_image_path(path).is_none()
}

fn mentions(source: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut excluded = HashSet::new();
    let mut inside_link = false;
    let mut in_code = false;
    let mut image_depth = 0usize;
    for event in TextMergeStream::new(Parser::new_ext(source, gfm::options())) {
        match event {
            Event::Start(Tag::CodeBlock(_)) => in_code = true,
            Event::End(TagEnd::CodeBlock) => in_code = false,
            Event::Start(Tag::Image { dest_url, .. }) => {
                image_depth += 1;
                let path = normalize_conversation_file_path_href(&dest_url);
                if local_svg(&path) {
                    excluded.insert(path.trim_start_matches("./").to_string());
                }
            }
            Event::End(TagEnd::Image) => image_depth -= 1,
            _ if image_depth > 0 => {}
            Event::Start(Tag::Link { dest_url, .. }) => {
                inside_link = true;
                paths.push(normalize_conversation_file_path_href(&dest_url));
            }
            Event::End(TagEnd::Link) => inside_link = false,
            _ if inside_link || in_code => {}
            Event::Code(value) => paths.push(normalize_conversation_file_path_href(&value)),
            Event::Text(value) => {
                for link in bare_prose_links(&value, 0) {
                    if let ConversationLinkAction::File(path) = link.action {
                        paths.push(strip_file_line_column_suffix(&path));
                    }
                }
            }
            _ => {}
        }
    }
    paths.retain(|path| {
        local_svg(path) && excluded.insert(path.trim_start_matches("./").to_string())
    });
    paths
}

fn resolved_previews(
    paths: &[String],
    mut resolve: impl FnMut(&str) -> ResolvedLocalImage,
) -> Vec<(String, String)> {
    let mut seen = HashSet::new();
    paths
        .iter()
        .filter_map(|path| {
            let ResolvedLocalImage::Found { url, absolute_path } = resolve(path) else {
                return None;
            };
            seen.insert(absolute_path.clone())
                .then_some((url, absolute_path))
        })
        .take(4)
        .collect()
}

impl ChroShell {
    pub(super) fn mentioned_svg_previews(
        &self,
        tab_id: TabId,
        source: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if !source
            .as_bytes()
            .windows(4)
            .any(|s| s.eq_ignore_ascii_case(b".svg"))
        {
            return Vec::new();
        }
        let mut cache = self.conversation_views.svg_mentions.borrow_mut();
        let uncached;
        let paths = if let Some(paths) = cache.get(source) {
            paths
        } else if source.len() <= 256 * 1024 {
            if cache.len() >= 64 {
                cache.clear();
            }
            cache
                .entry(source.to_owned())
                .or_insert_with(|| mentions(source))
        } else {
            uncached = mentions(source);
            &uncached
        };
        let now = ShellHost::now(cx);
        resolved_previews(paths, |path| {
            self.resolved_local_image(tab_id, path, false, now, cx)
        })
        .into_iter()
        .map(|(url, path)| {
            self.conversation_content_image(tab_id, url, path.clone(), Some(path), cx)
        })
        .collect()
    }
}

// Keep the overlay with its owning card. A recycled virtual row drops both
// the modal and its image lease.
#[derive(IntoElement)]
pub(super) struct Expand {
    pub(super) diagram: MermaidDiagram,
}

const GUTTER: f32 = 16.;

fn fitted_size(aspect: f32, width: f32, height: f32, scale: f32) -> (f32, f32) {
    let height = (height - GUTTER * 2.)
        .min((width - GUTTER * 2.) / aspect)
        .max(0.)
        * scale;
    (height * aspect, height)
}

fn anchored_offset(viewport: f32, offset: f32, anchor: f32, from: f32, to: f32) -> f32 {
    let inset = |length: f32| GUTTER.max((viewport - length) / 2.);
    let fraction = (anchor - offset - inset(from)) / from;
    (anchor - inset(to) - fraction * to).clamp((viewport - to - GUTTER * 2.).min(0.), 0.)
}

// Native menu shortcuts reach ChroShell before GPUI dispatches key events.
// The row still owns the modal; never retain it after the row is recycled.
#[derive(Default)]
struct OpenSvgs(HashMap<gpui::WindowId, WeakEntity<Option<Modal>>>);
impl gpui::Global for OpenSvgs {}

struct Modal {
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    scroll: ScrollHandle,
    aspect: f32,
    scale: f32,
}

impl ChroShell {
    pub(in crate::shell) fn zoom_open_svg(&self, factor: Option<f32>, cx: &mut App) -> bool {
        let state = cx
            .try_global::<OpenSvgs>()
            .and_then(|open| open.0.get(&self.window_handle.window_id()))
            .and_then(WeakEntity::upgrade);
        let Some(state) = state.filter(|state| state.read(cx).is_some()) else {
            return false;
        };
        Modal::zoom(&state, factor, None, cx);
        true
    }
}

fn next_scale(scale: f32, factor: Option<f32>) -> f32 {
    factor.map_or(1., |factor| (scale * factor).clamp(0.25, 5.))
}

impl Modal {
    fn zoom(
        state: &Entity<Option<Self>>,
        factor: Option<f32>,
        pointer: Option<Point<Pixels>>,
        cx: &mut App,
    ) {
        state.update(cx, |modal, cx| {
            let Some(modal) = modal else { return };
            let scale = next_scale(modal.scale, factor);
            let bounds = modal.scroll.bounds();
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let from = fitted_size(modal.aspect, w, h, modal.scale);
            let to = fitted_size(modal.aspect, w, h, scale);
            if scale <= 1. {
                modal.scroll.set_offset(point(px(0.), px(0.)));
            } else if from.0 > 0. && from.1 > 0. {
                let anchor = pointer.unwrap_or_else(|| bounds.center()) - bounds.origin;
                let offset = modal.scroll.offset();
                modal.scroll.set_offset(point(
                    px(anchored_offset(
                        w,
                        offset.x.into(),
                        anchor.x.into(),
                        from.0,
                        to.0,
                    )),
                    px(anchored_offset(
                        h,
                        offset.y.into(),
                        anchor.y.into(),
                        from.1,
                        to.1,
                    )),
                ));
            }
            modal.scale = scale;
            cx.notify();
        });
    }

    fn close(state: &Entity<Option<Self>>, window: &mut Window, cx: &mut App) {
        cx.default_global::<OpenSvgs>()
            .0
            .remove(&window.window_handle().window_id());
        state.update(cx, |state, cx| {
            if let Some(previous) = state.take().and_then(|modal| modal.previous) {
                previous.focus(window, cx);
            }
            cx.notify();
        });
    }
}

impl RenderOnce for Expand {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_state(cx, |_, _| None::<Modal>);
        let open = state.clone();
        let aspect = self.diagram.width / self.diagram.height;
        let button = div()
            .id("expand-svg")
            .size(px(22.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(3.))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .cursor_pointer()
            .child(icon("maximize-2", 13., p::muted()))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                let views = &mut cx.default_global::<OpenSvgs>().0;
                views.retain(|_, state| state.upgrade().is_some());
                views.insert(window.window_handle().window_id(), open.downgrade());
                open.update(cx, |modal, cx| {
                    let focus = cx.focus_handle();
                    let previous = window.focused(cx);
                    focus.focus(window, cx);
                    *modal = Some(Modal {
                        focus,
                        previous,
                        scale: 1.,
                        aspect,
                        scroll: ScrollHandle::new(),
                    });
                    cx.notify();
                });
            });
        let Some(modal) = state.read(cx) else {
            return button;
        };
        let scale = modal.scale;
        let backdrop = state.clone();
        let escape = state.clone();
        let controls =
            [("−", Some(0.8)), ("+", Some(1.25)), ("Fit", None)].map(|(text, factor)| {
                let state = state.clone();
                div()
                    .id(text)
                    .cursor_pointer()
                    .px(px(8.))
                    .child(text)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        Modal::zoom(&state, factor, None, cx);
                    })
            });
        let size = window.viewport_size();
        let width = (f32::from(size.width) - 56.).clamp(0., 1120.);
        let height = (f32::from(size.height) - 56.).clamp(0., 820.);
        // Border on each side and a 42px toolbar above the scroll area.
        let (vw, vh) = (width - 2., height - 44.);
        let (w, h) = fitted_size(aspect, vw, vh, scale);
        let gestures = state.clone();
        let overlay = div()
            .id("svg-backdrop")
            .w(size.width)
            .h(size.height)
            .occlude()
            .track_focus(&modal.focus)
            .on_key_down(move |event, window, cx| {
                if event.keystroke.key == "escape" {
                    Modal::close(&escape, window, cx);
                }
                cx.stop_propagation();
            })
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                Modal::close(&backdrop, window, cx);
            })
            .flex()
            .items_center()
            .justify_center()
            .p(px(28.))
            .bg(p::backdrop())
            .child(
                div()
                    .id("expanded-svg")
                    .w(px(width))
                    .h(px(height))
                    .max_w_full()
                    .max_h_full()
                    .flex()
                    .flex_col()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .text_color(p::text())
                    .overflow_hidden()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(12.))
                            .h(px(42.))
                            .border_b_1()
                            .border_color(p::card_border())
                            .text_size(px(12.))
                            .child("SVG")
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(format!("{:.0}%", scale * 100.))
                                    .children(controls)
                                    .child(
                                        div()
                                            .id("close-svg")
                                            .cursor_pointer()
                                            .p(px(6.))
                                            .child(icon("x", 14., p::muted()))
                                            .on_click(move |_, window, cx| {
                                                cx.stop_propagation();
                                                Modal::close(&state, window, cx);
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("svg-viewport")
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .horizontal_scroll()
                            .overflow_y_scroll()
                            .track_scroll(&modal.scroll)
                            .child(crate::shell::zoom::zoom_gesture(
                                modal.scroll.clone(),
                                move |factor, position, cx| {
                                    Modal::zoom(&gestures, Some(factor), Some(position), cx);
                                },
                            ))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(vw.max(w + GUTTER * 2.)))
                                    .h(px(vh.max(h + GUTTER * 2.)))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        image(&self.diagram)
                                            .flex_none()
                                            .w(px(w))
                                            .h(px(h))
                                            .object_fit(ObjectFit::Contain),
                                    ),
                            ),
                    ),
            );
        button.child(
            gpui::deferred(anchored().position(point(px(0.), px(0.))).child(overlay))
                .with_priority(50),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use ui_core::host::{FeedFrame, Handle, HostFuture, HostStream, Request, Response, Transport};

    struct Artwork;

    impl Transport for Artwork {
        fn asset(&self, path: String) -> HostFuture<Response> {
            assert!(path.contains("chart.svg"), "{path}");
            Box::pin(async {
                Ok(Response {
                    status: 200,
                    content_type: Some("image/svg+xml".into()),
                    revision: None,
                    body: br#"<svg xmlns="http://www.w3.org/2000/svg" width="480" height="460"><rect width="480" height="460"/></svg>"#.to_vec(),
                })
            })
        }
        fn request(&self, _: Request) -> HostFuture<Response> {
            unreachable!()
        }
        fn subscribe(&self, _: String) -> HostFuture<HostStream<FeedFrame>> {
            unreachable!()
        }
        fn send(&self, _: Handle, _: FeedFrame) -> HostFuture<()> {
            unreachable!()
        }
        fn connect(&self, _: String) -> HostFuture<(Handle, HostStream<FeedFrame>)> {
            unreachable!()
        }
        fn submit_feedback(&self, _: serde_json::Value) -> HostFuture<Response> {
            unreachable!()
        }
    }

    #[gpui::test]
    fn upward_scroll_preserves_visible_rows_across_svg_loads(cx: &mut gpui::TestAppContext) {
        use crate::shell::test_host::{open_fixture_project, open_window};
        use backend_protocol::{
            DisplayEntry, DisplayEntryKind, NormalizedEntry, NormalizedEntryType,
        };
        cx.update(|cx| crate::user_images::install_transport(Rc::new(Artwork), cx));
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut cx) = open_window(clock.clone(), Default::default(), cx);
        let project = open_fixture_project(&shell, &mut cx);
        cx.simulate_resize(size(px(880.), px(720.)));
        let entries = (0..80)
            .map(|i| {
                let content = match i {
                    11 => format!(
                        "```svg\n<svg width='480' height='380'>\n{}</svg>\n```",
                        "<rect width='10' height='10'/>\n".repeat(240)
                    ),
                    21 => "[chart](chart.svg)".into(),
                    31 => "![inline](/inline/chart.svg)".into(),
                    _ => format!("Transcript row {i}"),
                };
                DisplayEntry {
                    key: format!("message-{i}"),
                    run_id: backend_protocol::RunId::from_uuid(Uuid::nil()),
                    source_index: i,
                    kind: DisplayEntryKind::Normalized(Box::new(NormalizedEntry {
                        timestamp: None,
                        entry_type: if i % 2 == 0 {
                            NormalizedEntryType::UserMessage
                        } else {
                            NormalizedEntryType::AssistantMessage
                        },
                        content,
                        metadata: None,
                    }))
                    .into(),
                    wire: serde_json::Value::Null.into(),
                }
            })
            .collect::<Vec<_>>();
        let (state, task_id) = cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                let task = crate::shell::session::optimistic_new_task_row(
                    TabId::new(),
                    project,
                    "Scroll".into(),
                    shell.utc_now(),
                );
                shell.api.publish_tasks(vec![task.clone()]);
                let feed = shell.feed.take().unwrap();
                shell.apply_ui_feed(feed, cx);
                shell.open_session(task.id, task.title.clone(), cx);
                let tab = shell.active_surface_tab().expect("opened session").id;
                let rows = shell.rich_conversation_rows(&entries, false, None, cx);
                assert_eq!(rows.len(), entries.len());
                let state = ListState::new(
                    rows.len(),
                    ListAlignment::Top,
                    px(CONVERSATION_LIST_OVERDRAW),
                );
                pin_conversation_list_to_bottom(&state);
                let weak = cx.weak_entity();
                // Keep the real transcript and sticky header, independent of
                // the empty session history returned by the test host.
                let view = window.replace_root(cx, |_, _| {
                    ConversationListView::new(
                        tab,
                        weak,
                        state.clone(),
                        ConversationListContent(Arc::new(rows)),
                        shell.conversation_views.selection_registry(tab),
                        ConversationListPresentation {
                            active_find_row: None,
                            selection: None,
                            can_load_earlier: false,
                            anchored: false,
                            anchor_row: None,
                        },
                        clock,
                    )
                });
                shell
                    .conversation_views
                    .list_views
                    .borrow_mut()
                    .insert(tab, view);
                (state, task.id)
            })
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
        };
        let mut probed = false;
        // Repeat after the offscreen images have released their leases.
        for stride in [32., 24.] {
            pin_conversation_list_to_bottom(&state);
            draw(&mut cx);
            cx.run_until_parked();
            draw(&mut cx);
            assert!(state.bounds_for_item(79).is_some());
            if !probed {
                assert_eq!(state.measured_heights(31..32), [None]);
            }
            let mut seen = HashSet::new();
            let mut measured_above = false;
            for step in 0..400 {
                let viewport = state.viewport_bounds();
                let anchor = (state.logical_scroll_top().item_ix..state.item_count())
                    .find(|&ix| {
                        state
                            .bounds_for_item(ix)
                            .is_some_and(|b| b.bottom() > viewport.center().y)
                    })
                    .expect("a visible reference row");
                let before = state.bounds_for_item(anchor).unwrap().top();
                let previous = -state.scroll_px_offset_for_scrollbar().y;
                let distance = px(stride).min(previous);
                if distance == Pixels::ZERO {
                    break;
                }
                state.scroll_by(-distance);
                let mut last = before;
                for phase in 0..3 {
                    if phase > 0 {
                        cx.run_until_parked();
                    }
                    draw(&mut cx);
                    let top = state.logical_scroll_top();
                    let after = state
                        .bounds_for_item(anchor)
                        .expect("reference row remains visible")
                        .top();
                    let expected = if phase == 0 { distance } else { Pixels::ZERO };
                    assert!((after - last - expected).abs() <= px(1.),
                        "step {step}.{phase}, row {anchor}, {last:?} -> {after:?}, expected {expected:?}, top {top:?}");
                    last = after;
                    measured_above |= -state.scroll_px_offset_for_scrollbar().y > previous;
                    if let Some(height) = state.measured_heights(11..12)[0] {
                        assert!(height < px(600.), "expanded XML: {height:?}");
                    }
                    if matches!(top.item_ix, 11 | 21 | 31)
                        && state.bounds_for_item(top.item_ix).unwrap().size.height > px(450.)
                    {
                        seen.insert(top.item_ix);
                    }
                    // Resolve the file only once its row straddles the top.
                    if !probed && top.item_ix == 21 {
                        probed = true;
                        cx.update(|_, cx| {
                            shell.read(cx).sessions.clone().update(cx, |sessions, cx| {
                                let mut delta = crate::services::SessionFeedDelta::default();
                                delta.path_probes.insert(
                                    (
                                        backend_protocol::PathProbeScope::Task(task_id),
                                        "chart.svg".into(),
                                    ),
                                    Some(absolute_image_target("/auto/chart.svg")),
                                );
                                sessions.apply_feed(delta, cx);
                            })
                        });
                    }
                }
            }
            assert_eq!(state.logical_scroll_top(), ListOffset::default());
            assert_eq!(seen, HashSet::from([11, 21, 31]));
            if stride == 32. {
                assert!(
                    measured_above,
                    "cold leading measurements changed the scrollbar"
                );
            }
        }
    }

    #[test]
    fn dashboard_fits_both_axes_and_pinch_crosses_fit_in_both_directions() {
        let aspect = 1960. / 1910.;
        for (w, h) in [(1100., 740.), (400., 680.)] {
            let (x, y) = fitted_size(aspect, w, h, 1.);
            assert!(x <= w - 32. && y <= h - 32.);
            assert!((x / y - aspect).abs() < 0.001);
        }
        let pinch = |scale, delta| next_scale(scale, Some(crate::pane_zoom::magnify_factor(delta)));
        let enlarged = pinch(1., 1.);
        assert_eq!(enlarged, 2.);
        assert_eq!(pinch(enlarged, -0.5), 1.);
        assert_eq!(pinch(1., -0.5), 0.5);
        assert_eq!(pinch(1., -1.), 0.25);
        assert_eq!(pinch(1., 10.), 5.);
        assert_eq!(next_scale(0.25, None), 1.);
        let offset = anchored_offset(500., 0., 250., 400., 800.);
        assert_eq!(GUTTER + offset + 800. / 2., 250.);
        assert_eq!(anchored_offset(500., offset, 250., 800., 400.), 0.);
    }

    const COLORS: &str = r#"<svg width="20" height="10"><rect width="10" height="10" fill="red"/><rect x="10" width="10" height="10" fill="blue"/></svg>"#;

    #[test]
    fn svg_fence_requires_its_actual_closing_marker() {
        for (end, expected) in [("", false), ("```", false), ("~~~~", false), ("````", true)] {
            let source = format!("````SVG\n{COLORS}\n{end}");
            let blocks = gfm::blocks(&source, &parser::parse_vault_document(&source).lines);
            let [ConversationMarkdownBlock::Code { language, body }] = &blocks[..] else {
                panic!("expected one block");
            };
            assert_eq!(language.eq_ignore_ascii_case("svg"), expected);
            if expected {
                let art = DiagramKind::Svg.render(body).unwrap();
                assert_eq!((art.width, art.height), (20., 10.));
            }
        }
    }

    #[test]
    fn malformed_or_active_svg_stays_raw() {
        for body in [
            "<svg><rect/>",
            "<svg><unknown/></svg>",
            "<svg><rect></svg>",
            "<html><svg></svg></html>",
            "<svg><rect/><script>alert(1)</script></svg>",
            "<svg onload='run()'></svg>",
            "<svg><foreignObject/></svg>",
            "<svg><image href='/tmp/file'/></svg>",
            "<svg><use href='other.svg#id'/></svg>",
        ] {
            assert!(DiagramKind::Svg.render(body).is_err(), "{body}");
        }
    }

    #[test]
    fn svg_user_image_payload_preserves_red_and_blue() {
        let uri = data_url(&diagram(COLORS).unwrap());
        let bytes = STANDARD
            .decode(uri.strip_prefix("data:image/svg+xml;base64,").unwrap())
            .unwrap();
        let tree = usvg::Tree::from_data(&bytes, &usvg::Options::default()).unwrap();
        let mut pixels = tiny_skia::Pixmap::new(20, 10).unwrap();
        resvg::render(
            &tree,
            tiny_skia::Transform::identity(),
            &mut pixels.as_mut(),
        );
        assert_eq!(&pixels.data()[..4], &[255, 0, 0, 255]);
        assert_eq!(&pixels.data()[40..44], &[0, 0, 255, 255]);
    }

    #[test]
    fn mentions_keep_source_order_and_exclude_images_anywhere_in_reply() {
        let reply = concat!(
            "`accounts/docs/board.svg` [図](docs/a%20b.SVG) accounts/docs/board.svg、other.svg。\n",
            "![図](docs/a%20b.SVG) [別](more.svg) https://example.org/out.svg\n",
            "```text\nignored.svg\n```\n",
            "![done](./shown.svg) shown.svg .chro-context/attachment.svg"
        );
        assert_eq!(
            mentions(reply),
            ["accounts/docs/board.svg", "other.svg", "more.svg"]
        );
    }

    #[test]
    fn file_urls_in_list_items_share_image_exclusions_and_ignore_source_positions() {
        let reply = concat!(
            "- **全体運用SVG表** : [operations-dashboard.svg](file:///Users/me/operations-dashboard.svg)",
            "（再集計スクリプト : [build_dashboard.py](file:///Users/me/build_dashboard.py)）\n",
            "- `file:///Users/me/My%20Board.svg` [図](file://localhost/tmp/chart.svg#L10C2-L20C4)\n",
            "- [remote](file://remote-host/share/file.svg) [bad](javascript:x/file.svg)\n",
            "![alt](file://localhost/Users/me/My%20Board.svg)",
        );
        assert_eq!(
            mentions(reply),
            ["/Users/me/operations-dashboard.svg", "/tmp/chart.svg"]
        );
    }

    #[test]
    fn only_four_distinct_confirmed_files_and_retry_after_index_update() {
        let reply = "missing.svg pending.svg a.svg ./a.svg b.svg c.svg d.svg e.svg";
        let resolve = |path: &str| match path {
            "missing.svg" => ResolvedLocalImage::Missing,
            "pending.svg" => ResolvedLocalImage::Pending,
            _ => ResolvedLocalImage::Found {
                url: path.into(),
                absolute_path: format!("/repo/{}", path.trim_start_matches("./")),
            },
        };
        let images = resolved_previews(&mentions(reply), resolve);
        assert_eq!(images.len(), 4);
        assert_eq!(images[3].1, "/repo/d.svg");
        assert!(resolved_previews(&mentions("pending.svg"), resolve).is_empty());
        assert_eq!(
            resolved_previews(&mentions("pending.svg"), |_| resolve("a.svg")).len(),
            1
        );
    }
}
