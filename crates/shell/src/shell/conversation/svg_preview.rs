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
        && looks_like_conversation_file_path(path)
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
                        paths.push(path);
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

struct Modal {
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    scale: f32,
}

impl Modal {
    fn close(state: &Entity<Option<Self>>, window: &mut Window, cx: &mut App) {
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
                open.update(cx, |modal, cx| {
                    let focus = cx.focus_handle();
                    let previous = window.focused(cx);
                    focus.focus(window, cx);
                    *modal = Some(Modal {
                        focus,
                        previous,
                        scale: 1.5,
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
        let controls = [("−", 0.8), ("+", 1.25)].map(|(text, factor)| {
            let state = state.clone();
            div()
                .id(text)
                .cursor_pointer()
                .px(px(8.))
                .child(text)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    state.update(cx, |modal, cx| {
                        if let Some(modal) = modal {
                            modal.scale = (modal.scale * factor).clamp(0.25, 5.);
                            cx.notify();
                        }
                    });
                })
        });
        let size = window.viewport_size();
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
                    // Preserve room for the toolbar on small diagrams. Beyond
                    // the viewport, keep zooming the image inside the scroll area.
                    .w(px((self.diagram.width * scale + 34.).clamp(260., 1120.)))
                    .h(px((self.diagram.height * scale + 76.).min(820.)))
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
                            .p(px(16.))
                            .child(
                                image(&self.diagram)
                                    .flex_none()
                                    .w(px(self.diagram.width * scale))
                                    .h(px(self.diagram.height * scale))
                                    .object_fit(ObjectFit::Contain),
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
