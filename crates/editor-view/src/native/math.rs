//! Bounded asynchronous equation previews for the production native editor.

use std::sync::Arc;

use super::*;

pub(super) struct MathBlock {
    pub first: usize,
    pub range: Range<usize>,
    pub tex: String,
    pub rows: usize,
}

pub(super) fn block_at(cache: &DocumentCache, row: usize) -> Option<MathBlock> {
    use parser::LineKind;
    if !matches!(
        cache.line(row)?.line_kind,
        LineKind::MathOpen | LineKind::MathBody | LineKind::MathClose
    ) {
        return None;
    }
    let block = cache.block_rows(row)?;
    let first = block.start;
    let last = block.end - 1;
    if last <= first + 1 || cache.line(last)?.line_kind != LineKind::MathClose {
        return None;
    }
    Some(MathBlock {
        first,
        range: cache.line(first)?.line_range.start..cache.line(last)?.line_range.end,
        tex: cache
            .slice(cache.line(first + 1)?.line_range.start..cache.line(last - 1)?.line_range.end)?
            .trim()
            .to_string(),
        rows: block.len(),
    })
}

impl NativeMarkdownEditor {
    pub(super) fn queue_math(&mut self, tex: &str, display: bool, cx: &mut Context<Self>) {
        let key = (tex.to_string(), display, self.dark);
        if self.math.contains_key(&key) {
            return;
        }
        if self.math.len() >= 128 {
            if let Some(stale) = self
                .math
                .iter()
                .find(|(_, state)| !matches!(state, render_gpui::MathPreview::Loading))
                .map(|(key, _)| key.clone())
            {
                self.math.remove(&stale);
            } else {
                return;
            }
        }
        if tex.len() > 8192 {
            self.math.insert(
                key,
                render_gpui::MathPreview::Failed("Equation exceeds preview size".into()),
            );
            return;
        }
        self.math
            .insert(key.clone(), render_gpui::MathPreview::Loading);
        let tex = tex.to_string();
        let foreground = editor_theme(self.dark).foreground;
        let task = cx.background_executor().spawn(async move {
            let ast = ratex_parser::parser::parse(&tex).map_err(|error| error.to_string())?;
            let style = if display {
                ratex_types::math_style::MathStyle::Display
            } else {
                ratex_types::math_style::MathStyle::Text
            };
            let options = ratex_layout::LayoutOptions::default()
                .with_style(style)
                .with_color(ratex_types::color::Color::new(
                    foreground.r,
                    foreground.g,
                    foreground.b,
                    foreground.a,
                ));
            let layout = ratex_layout::layout(&ast, &options);
            ratex_render::render_to_png(
                &ratex_layout::to_display_list(&layout),
                &ratex_render::RenderOptions {
                    font_size: if display { 21.75 } else { 15.75 },
                    padding: if display { 5.0 } else { 1.0 },
                    background_color: ratex_types::color::Color::new(0.0, 0.0, 0.0, 0.0),
                    font_dir: String::new(),
                    device_pixel_ratio: 2.0,
                },
            )
        });
        cx.spawn(async move |editor, cx| {
            let timeout = cx.background_executor().timer(Duration::from_secs(12));
            futures::pin_mut!(task, timeout);
            let result = match futures::future::select(task, timeout).await {
                futures::future::Either::Left((result, _)) => result,
                futures::future::Either::Right(_) => Err("Equation preview timed out".into()),
            };
            let _ = editor.update(cx, |editor, cx| {
                let preview = match result {
                    Ok(png) if png.len() <= 4 * 1024 * 1024 => render_gpui::MathPreview::Ready(
                        Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, png)),
                    ),
                    Ok(_) => render_gpui::MathPreview::Failed(
                        "Equation preview exceeds size limit".into(),
                    ),
                    Err(error) => render_gpui::MathPreview::Failed(error.into()),
                };
                editor.math.insert(key, preview);
                cx.notify();
            });
        })
        .detach();
    }
}
